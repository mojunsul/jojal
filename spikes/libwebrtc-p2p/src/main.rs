//! LiveKit 서버 없이 libwebrtc만으로 P2P 연결이 되는지 확인하는 실험.
//!
//! 한 프로세스 안에 피어 A와 B를 만들고, 우리 시그널링을 흉내 낸 채널로
//! SDP와 ICE 후보를 "문자열"로 주고받는다. 실제 시그널링 서버도 문자열만
//! 전달하면 되므로, 여기서 되면 서버 PC의 시그널링 서버로 그대로 옮길 수 있다.
//!
//! 확인 항목:
//! 1. 두 피어가 Connected 상태가 되는가
//! 2. 데이터 채널로 텍스트를 주고받는가 (채팅·제어 메시지용)
//! 3. A가 보낸 440Hz 오디오가 Opus로 인코딩되어 B에서 디코딩되는가

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use libwebrtc::audio_frame::AudioFrame;
use libwebrtc::audio_source::native::NativeAudioSource;
use libwebrtc::audio_source::AudioSourceOptions;
use libwebrtc::audio_stream::native::NativeAudioStream;
use libwebrtc::data_channel::{DataChannelInit, DataChannelState};
use libwebrtc::ice_candidate::IceCandidate;
use libwebrtc::media_stream_track::MediaStreamTrack;
use libwebrtc::peer_connection::{OfferOptions, PeerConnection, PeerConnectionState};
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::peer_connection_factory::{PeerConnectionFactory, RtcConfiguration};
use libwebrtc::session_description::{SdpType, SessionDescription};
use tokio::sync::{mpsc, oneshot, watch};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u32 = 1;
const FRAME_MS: u32 = 10;
const TONE_HZ: f32 = 440.0;
const AUDIO_SECONDS: u64 = 3;

/// 시그널링 메시지. 실제 서버를 거치는 것처럼 문자열로만 들고 다닌다.
#[derive(Debug)]
enum Signal {
    Sdp {
        kind: String,
        sdp: String,
    },
    Candidate {
        mid: String,
        mline: i32,
        sdp: String,
    },
}

fn connection_watch(
    pc: &PeerConnection,
    name: &'static str,
) -> watch::Receiver<PeerConnectionState> {
    let (tx, rx) = watch::channel(PeerConnectionState::New);
    pc.on_connection_state_change(Some(Box::new(move |state| {
        println!("[{name}] 연결 상태: {state:?}");
        let _ = tx.send(state);
    })));
    rx
}

fn forward_candidates(pc: &PeerConnection, to: mpsc::UnboundedSender<Signal>) {
    pc.on_ice_candidate(Some(Box::new(move |c: IceCandidate| {
        let _ = to.send(Signal::Candidate {
            mid: c.sdp_mid(),
            mline: c.sdp_mline_index(),
            sdp: c.candidate(),
        });
    })));
}

async fn wait_connected(mut rx: watch::Receiver<PeerConnectionState>) -> Result<()> {
    loop {
        match *rx.borrow_and_update() {
            PeerConnectionState::Connected => return Ok(()),
            PeerConnectionState::Failed => bail!("연결 실패"),
            _ => {}
        }
        rx.changed().await?;
    }
}

/// 원격 SDP를 넣은 뒤에 남은 시그널(후보)을 계속 반영한다.
fn spawn_candidate_pump(
    pc: PeerConnection,
    held: Vec<Signal>,
    mut rx: mpsc::UnboundedReceiver<Signal>,
    name: &'static str,
) {
    tokio::spawn(async move {
        let mut count = 0;
        let mut held = held.into_iter();
        loop {
            let sig = match held.next() {
                Some(s) => s,
                None => match rx.recv().await {
                    Some(s) => s,
                    None => break,
                },
            };
            if let Signal::Candidate { mid, mline, sdp } = sig {
                match IceCandidate::parse(&mid, mline, &sdp) {
                    Ok(c) => {
                        if let Err(e) = pc.add_ice_candidate(c).await {
                            eprintln!("[{name}] 후보 추가 실패: {e:?}");
                        } else {
                            count += 1;
                            println!("[{name}] ICE 후보 {count}개 반영: {sdp}");
                        }
                    }
                    Err(e) => eprintln!("[{name}] 후보 파싱 실패: {e}"),
                }
            }
        }
    });
}

fn tone_frame(phase: &mut f32) -> AudioFrame<'static> {
    let samples = (SAMPLE_RATE * FRAME_MS / 1000) as usize;
    let mut data = Vec::with_capacity(samples);
    let step = 2.0 * std::f32::consts::PI * TONE_HZ / SAMPLE_RATE as f32;
    for _ in 0..samples {
        data.push((phase.sin() * 0.3 * i16::MAX as f32) as i16);
        *phase += step;
        if *phase > 2.0 * std::f32::consts::PI {
            *phase -= 2.0 * std::f32::consts::PI;
        }
    }
    AudioFrame {
        data: data.into(),
        sample_rate: SAMPLE_RATE,
        num_channels: CHANNELS,
        samples_per_channel: samples as u32,
    }
}

/// 샘플이 0을 지나는 횟수로 대략의 주파수를 잰다.
fn estimate_hz(samples: &[i16], sample_rate: u32) -> f32 {
    let crossings = samples
        .windows(2)
        .filter(|w| (w[0] < 0) != (w[1] < 0))
        .count();
    crossings as f32 / 2.0 / (samples.len() as f32 / sample_rate as f32)
}

#[tokio::main]
async fn main() -> Result<()> {
    let started = Instant::now();
    // ICE 서버 없이(호스트 후보만) 시작한다. 실제 앱에서는 서버 PC의 STUN/TURN을 넣는다.
    let factory = PeerConnectionFactory::default();
    let a = factory.create_peer_connection(RtcConfiguration::default())?;
    let b = factory.create_peer_connection(RtcConfiguration::default())?;
    println!("피어 연결 2개 생성 ({:?})", started.elapsed());

    let state_a = connection_watch(&a, "A");
    let state_b = connection_watch(&b, "B");

    // A -> B, B -> A 시그널 통로 (서버 PC의 시그널링 서버 자리)
    let (to_b, from_a) = mpsc::unbounded_channel::<Signal>();
    let (to_a, from_b) = mpsc::unbounded_channel::<Signal>();
    forward_candidates(&a, to_b.clone());
    forward_candidates(&b, to_a.clone());

    // 데이터 채널: B가 받는 쪽
    let (msg_tx, msg_rx) = oneshot::channel::<String>();
    let msg_tx = Arc::new(parking_lot_free::Slot::new(msg_tx));
    b.on_data_channel(Some(Box::new(move |dc| {
        println!("[B] 데이터 채널 수신: {}", dc.label());
        let slot = msg_tx.clone();
        dc.on_message(Some(Box::new(move |buf| {
            let text = String::from_utf8_lossy(buf.data).to_string();
            slot.send(text);
        })));
        // 콜백 안에서 채널이 사라지지 않게 잡아 둔다.
        std::mem::forget(dc);
    })));
    let dc_a = a.create_data_channel("chat", DataChannelInit::default())?;
    let (open_tx, open_rx) = oneshot::channel::<()>();
    let open_tx = Arc::new(parking_lot_free::Slot::new(open_tx));
    dc_a.on_state_change(Some(Box::new(move |s| {
        println!("[A] 데이터 채널 상태: {s:?}");
        if s == DataChannelState::Open {
            open_tx.send(());
        }
    })));

    // 오디오: A가 440Hz를 보내고 B가 받는다.
    let source = NativeAudioSource::new(AudioSourceOptions::default(), SAMPLE_RATE, CHANNELS, 100);
    let track = factory.create_audio_track("tone", source.clone());
    a.add_track(MediaStreamTrack::Audio(track), &["jojal"])?;

    let (track_tx, track_rx) = oneshot::channel::<MediaStreamTrack>();
    let track_tx = Arc::new(parking_lot_free::Slot::new(track_tx));
    b.on_track(Some(Box::new(move |ev| {
        println!("[B] 원격 트랙 수신");
        track_tx.send(ev.track);
    })));

    // SDP 교환: A offer -> 문자열 -> B answer -> 문자열 -> A
    let offer = a
        .create_offer(OfferOptions {
            offer_to_receive_audio: None,
            ..Default::default()
        })
        .await?;
    a.set_local_description(offer.clone()).await?;
    to_b.send(Signal::Sdp {
        kind: offer.sdp_type().to_string(),
        sdp: offer.to_string(),
    })?;

    let mut from_a = from_a;
    let (Signal::Sdp { kind, sdp }, held_for_b) =
        recv_sdp(&mut from_a).await.context("offer 없음")?
    else {
        bail!("offer 없음")
    };
    println!("[B] {kind} 수신 ({} 바이트)", sdp.len());
    b.set_remote_description(SessionDescription::parse(&sdp, kind.parse().unwrap())?)
        .await?;
    let answer = b.create_answer(Default::default()).await?;
    b.set_local_description(answer.clone()).await?;
    to_a.send(Signal::Sdp {
        kind: answer.sdp_type().to_string(),
        sdp: answer.to_string(),
    })?;

    let mut from_b = from_b;
    let (Signal::Sdp { kind, sdp }, held_for_a) =
        recv_sdp(&mut from_b).await.context("answer 없음")?
    else {
        bail!("answer 없음")
    };
    println!("[A] {kind} 수신 ({} 바이트)", sdp.len());
    if let Some(codec) = sdp.lines().find(|l| l.starts_with("a=rtpmap:")) {
        println!(
            "[A] 합의된 오디오 코덱: {}",
            codec.trim_start_matches("a=rtpmap:")
        );
    }
    a.set_remote_description(SessionDescription::parse(&sdp, SdpType::Answer)?)
        .await?;

    // 이제 양쪽 모두 원격 SDP가 있으니 후보를 흘려 넣는다.
    spawn_candidate_pump(b.clone(), held_for_b, from_a, "B");
    spawn_candidate_pump(a.clone(), held_for_a, from_b, "A");

    tokio::time::timeout(Duration::from_secs(15), async {
        wait_connected(state_a).await?;
        wait_connected(state_b).await
    })
    .await
    .context("15초 안에 연결되지 않음")??;
    println!("✅ P2P 연결 성공 ({:?})", started.elapsed());

    // 데이터 채널
    tokio::time::timeout(Duration::from_secs(10), open_rx)
        .await
        .context("데이터 채널 열림 대기 초과")??;
    dc_a.send("안녕, 조잘!".as_bytes(), false)?;
    let got = tokio::time::timeout(Duration::from_secs(10), msg_rx)
        .await
        .context("메시지 대기 초과")??;
    println!("[B] 메시지 받음: {got}");
    if got != "안녕, 조잘!" {
        bail!("메시지가 다름: {got}");
    }
    println!("✅ 데이터 채널 성공");

    // 오디오 송신 루프
    let sending = Arc::new(AtomicBool::new(true));
    let send_flag = sending.clone();
    let sender = tokio::spawn(async move {
        let mut phase = 0.0f32;
        let mut ticker = tokio::time::interval(Duration::from_millis(FRAME_MS as u64));
        while send_flag.load(Ordering::Relaxed) {
            ticker.tick().await;
            let frame = tone_frame(&mut phase);
            if let Err(e) = source.capture_frame(&frame).await {
                eprintln!("[A] 오디오 프레임 넣기 실패: {e:?}");
            }
        }
    });

    let remote = tokio::time::timeout(Duration::from_secs(10), track_rx)
        .await
        .context("원격 트랙 대기 초과")??;
    let MediaStreamTrack::Audio(remote_audio) = remote else {
        bail!("오디오 트랙이 아님")
    };
    let mut stream = NativeAudioStream::new(remote_audio, SAMPLE_RATE as i32, CHANNELS as i32);

    let mut frames = 0usize;
    let mut loud_frames = 0usize;
    let mut tail: Vec<i16> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(AUDIO_SECONDS);
    while Instant::now() < deadline {
        let Ok(Some(frame)) = tokio::time::timeout(Duration::from_secs(2), stream.next()).await
        else {
            break;
        };
        frames += 1;
        let peak = frame
            .data
            .iter()
            .map(|s| s.unsigned_abs())
            .max()
            .unwrap_or(0);
        if peak > 1000 {
            loud_frames += 1;
            tail.extend_from_slice(&frame.data);
            if tail.len() > SAMPLE_RATE as usize {
                tail.drain(..tail.len() - SAMPLE_RATE as usize);
            }
        }
    }
    sending.store(false, Ordering::Relaxed);
    let _ = sender.await;

    let hz = if tail.is_empty() {
        0.0
    } else {
        estimate_hz(&tail, SAMPLE_RATE)
    };
    println!("[B] 오디오 프레임 {frames}개 수신, 소리 있는 프레임 {loud_frames}개, 추정 주파수 {hz:.0}Hz");
    if loud_frames < 50 || (hz - TONE_HZ).abs() > 40.0 {
        bail!("오디오를 제대로 받지 못함");
    }
    println!("✅ 오디오 전달 성공 (Opus 인코딩/디코딩 경유)");

    let stats = a.get_stats().await.map(|s| s.len()).unwrap_or(0);
    println!("통계 항목 {stats}개, 총 소요 {:?}", started.elapsed());
    a.close();
    b.close();
    Ok(())
}

/// SDP가 나올 때까지 받는다. 그보다 먼저 온 후보는 버리지 않고 돌려준다.
async fn recv_sdp(rx: &mut mpsc::UnboundedReceiver<Signal>) -> Option<(Signal, Vec<Signal>)> {
    let mut held = Vec::new();
    loop {
        match rx.recv().await? {
            s @ Signal::Sdp { .. } => return Some((s, held)),
            other => held.push(other),
        }
    }
}

/// 콜백(FnMut)에서 oneshot을 한 번만 보내기 위한 작은 도우미.
mod parking_lot_free {
    use std::sync::Mutex;
    use tokio::sync::oneshot;

    pub struct Slot<T>(Mutex<Option<oneshot::Sender<T>>>);

    impl<T> Slot<T> {
        pub fn new(tx: oneshot::Sender<T>) -> Self {
            Self(Mutex::new(Some(tx)))
        }

        pub fn send(&self, value: T) {
            if let Some(tx) = self.0.lock().unwrap().take() {
                let _ = tx.send(value);
            }
        }
    }
}
