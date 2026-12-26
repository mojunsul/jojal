//! 영상 되돌려 받기(loopback) 시험.
//!
//! 이 컴퓨터 안에 피어 연결 두 개를 만들고, 한쪽은 시험 영상을 실제로 압축(VP8/H.264)해서 보내고
//! 다른 쪽은 받아서 푼다. 네트워크는 거치지 않지만, 3단계에서 상대 화면 공유를 받을 때
//! 받는 쪽이 하는 일(복호화, 프레임 넘기기)과 같은 길을 지난다.
//!
//! 보낸 프레임마다 위쪽 칸에 번호를 찍어 두고 받은 프레임에서 번호를 읽으므로,
//! 보낸 때부터 받아서 풀 때까지 걸린 시간을 프레임 단위로 잴 수 있다.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use libwebrtc::ice_candidate::IceCandidate;
use libwebrtc::media_stream_track::MediaStreamTrack;
use libwebrtc::peer_connection::{OfferOptions, PeerConnection, PeerConnectionState};
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::peer_connection_factory::{PeerConnectionFactory, RtcConfiguration};
use libwebrtc::video_frame::{BoxVideoFrame, I420Buffer, VideoFrame, VideoRotation};
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_source::VideoResolution;
use libwebrtc::video_stream::native::NativeVideoStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::TestPattern;

/// 되돌려 받기 설정.
#[derive(Debug, Clone)]
pub struct LoopbackConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// 최대 비트레이트 (bps). 설계 문서의 1080p 화면 공유 가정은 약 2.5Mbps.
    pub max_bitrate_bps: u64,
}

impl Default for LoopbackConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 30,
            max_bitrate_bps: 3_000_000,
        }
    }
}

/// 보낸 프레임 번호와 보낸 시각을 기억해 둘 최대 개수.
const SENT_HISTORY: usize = 600;

/// 진행 중인 되돌려 받기. 버리면 연결을 닫는다.
pub struct LoopbackVideo {
    frames: mpsc::Receiver<BoxVideoFrame>,
    sent: Arc<Mutex<VecDeque<(u16, Instant)>>>,
    sender_pc: PeerConnection,
    receiver_pc: PeerConnection,
    pump: JoinHandle<()>,
    forward: JoinHandle<()>,
    _factory: PeerConnectionFactory,
}

impl LoopbackVideo {
    /// 받아서 푼 다음 프레임. 연결이 끝나면 `None`.
    pub async fn next_frame(&mut self) -> Option<BoxVideoFrame> {
        self.frames.recv().await
    }

    /// 화면에 찍힌 번호가 `counter`인 프레임을 보낸 시각.
    pub fn sent_at(&self, counter: u16) -> Option<Instant> {
        let sent = self.sent.lock().ok()?;
        sent.iter()
            .rev()
            .find(|(c, _)| *c == counter)
            .map(|(_, t)| *t)
    }
}

impl Drop for LoopbackVideo {
    fn drop(&mut self) {
        self.pump.abort();
        self.forward.abort();
        self.sender_pc.close();
        self.receiver_pc.close();
    }
}

/// 되돌려 받기를 시작한다. 두 연결이 이어지고 첫 영상 트랙이 생기면 돌려준다.
pub async fn start(config: LoopbackConfig) -> Result<LoopbackVideo> {
    let factory = PeerConnectionFactory::default();
    let rtc = RtcConfiguration::default();
    let sender_pc = factory
        .create_peer_connection(rtc.clone())
        .map_err(|e| anyhow!("보내는 쪽 연결 만들기 실패: {e:?}"))?;
    let receiver_pc = factory
        .create_peer_connection(rtc)
        .map_err(|e| anyhow!("받는 쪽 연결 만들기 실패: {e:?}"))?;

    // ICE 후보를 서로에게 바로 넘긴다 (같은 프로세스라 시그널링 서버가 필요 없음).
    let (to_receiver, mut cand_for_receiver) = mpsc::unbounded_channel::<IceCandidate>();
    let (to_sender, mut cand_for_sender) = mpsc::unbounded_channel::<IceCandidate>();
    sender_pc.on_ice_candidate(Some(Box::new(move |c| {
        let _ = to_receiver.send(c);
    })));
    receiver_pc.on_ice_candidate(Some(Box::new(move |c| {
        let _ = to_sender.send(c);
    })));
    let (state_tx, mut state_rx) = mpsc::unbounded_channel();
    receiver_pc.on_connection_state_change(Some(Box::new(move |s| {
        let _ = state_tx.send(s);
    })));
    let (track_tx, mut track_rx) = mpsc::unbounded_channel();
    receiver_pc.on_track(Some(Box::new(move |ev| {
        let _ = track_tx.send(ev.track);
    })));

    // 시험 영상 트랙. 화면 공유처럼 "선명도 우선"으로 보내도록 screencast로 표시한다.
    let source = NativeVideoSource::new(
        VideoResolution {
            width: config.width,
            height: config.height,
        },
        true,
    );
    let track = factory.create_video_track("jojal-loopback", source.clone());
    let sender = sender_pc
        .add_track(MediaStreamTrack::Video(track), &["jojal-loopback"])
        .map_err(|e| anyhow!("영상 트랙 추가 실패: {e:?}"))?;

    let offer = sender_pc
        .create_offer(OfferOptions::default())
        .await
        .map_err(|e| anyhow!("제안 만들기 실패: {e:?}"))?;
    sender_pc
        .set_local_description(offer.clone())
        .await
        .map_err(|e| anyhow!("제안 설정 실패: {e:?}"))?;
    receiver_pc
        .set_remote_description(offer)
        .await
        .map_err(|e| anyhow!("받는 쪽 제안 설정 실패: {e:?}"))?;
    let answer = receiver_pc
        .create_answer(Default::default())
        .await
        .map_err(|e| anyhow!("응답 만들기 실패: {e:?}"))?;
    receiver_pc
        .set_local_description(answer.clone())
        .await
        .map_err(|e| anyhow!("응답 설정 실패: {e:?}"))?;
    sender_pc
        .set_remote_description(answer)
        .await
        .map_err(|e| anyhow!("보내는 쪽 응답 설정 실패: {e:?}"))?;

    // 최대 비트레이트를 건다 (설계 문서의 1080p 화면 공유 가정과 비슷하게).
    let mut params = sender.parameters();
    for enc in &mut params.encodings {
        enc.max_bitrate = Some(config.max_bitrate_bps);
        enc.max_framerate = Some(config.fps as f64);
    }
    if let Err(e) = sender.set_parameters(params) {
        log::warn!("비트레이트 상한 설정 실패: {e:?}");
    }

    // 연결될 때까지 후보를 주고받는다.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut track = None;
    loop {
        tokio::select! {
            Some(c) = cand_for_receiver.recv() => add_candidate(&receiver_pc, c).await,
            Some(c) = cand_for_sender.recv() => add_candidate(&sender_pc, c).await,
            Some(t) = track_rx.recv() => track = Some(t),
            Some(s) = state_rx.recv() => {
                match s {
                    PeerConnectionState::Connected => break,
                    PeerConnectionState::Failed => return Err(anyhow!("되돌려 받기 연결 실패")),
                    _ => {}
                }
            }
            _ = tokio::time::sleep_until(deadline) => return Err(anyhow!("되돌려 받기 연결 시간 초과")),
        }
    }
    let track = match track {
        Some(t) => t,
        None => tokio::time::timeout(Duration::from_secs(5), track_rx.recv())
            .await
            .ok()
            .flatten()
            .ok_or_else(|| anyhow!("받는 쪽에 영상 트랙이 오지 않음"))?,
    };
    let MediaStreamTrack::Video(video) = track else {
        return Err(anyhow!("받은 트랙이 영상이 아님"));
    };

    // 연결 뒤에 늦게 오는 후보도 계속 넘긴다.
    let (spc, rpc) = (sender_pc.clone(), receiver_pc.clone());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                Some(c) = cand_for_receiver.recv() => add_candidate(&rpc, c).await,
                Some(c) = cand_for_sender.recv() => add_candidate(&spc, c).await,
                else => break,
            }
        }
    });

    // 받은 프레임을 넘긴다. 받는 쪽이 늦으면 오래된 프레임은 버린다(최신 2장만 둠).
    let (frames_tx, frames_rx) = mpsc::channel(2);
    let mut stream = NativeVideoStream::new(video);
    let forward = tokio::spawn(async move {
        while let Some(frame) = stream.next().await {
            match frames_tx.try_send(frame) {
                Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                Err(mpsc::error::TrySendError::Closed(_)) => break,
            }
        }
    });

    // 시험 영상을 정해진 fps로 보낸다.
    let sent = Arc::new(Mutex::new(VecDeque::with_capacity(SENT_HISTORY)));
    let sent_log = sent.clone();
    let (w, h, fps) = (config.width, config.height, config.fps.max(1));
    let pump = tokio::spawn(async move {
        let mut pattern = TestPattern::new(w, h);
        let mut tick = tokio::time::interval(Duration::from_secs_f64(1.0 / fps as f64));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let started = Instant::now();
        loop {
            tick.tick().await;
            let counter = pattern.frames_made() as u16;
            let buf: I420Buffer = pattern.next_frame();
            let now = Instant::now();
            let frame = VideoFrame {
                rotation: VideoRotation::VideoRotation0,
                timestamp_us: now.duration_since(started).as_micros() as i64,
                frame_metadata: None,
                buffer: buf,
            };
            if let Ok(mut log) = sent_log.lock() {
                if log.len() >= SENT_HISTORY {
                    log.pop_front();
                }
                log.push_back((counter, now));
            }
            source.capture_frame(&frame);
        }
    });

    Ok(LoopbackVideo {
        frames: frames_rx,
        sent,
        sender_pc,
        receiver_pc,
        pump,
        forward,
        _factory: factory,
    })
}

async fn add_candidate(pc: &PeerConnection, c: IceCandidate) {
    if let Err(e) = pc.add_ice_candidate(c).await {
        log::debug!("ICE 후보 추가 실패: {e:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{rgba_len, write_rgba};

    /// 작은 해상도로 실제 압축·복호화를 거쳐 프레임이 오는지, 번호가 읽히는지 본다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn frames_come_back_through_codec() {
        let mut lb = start(LoopbackConfig {
            width: 640,
            height: 360,
            fps: 30,
            max_bitrate_bps: 1_500_000,
        })
        .await
        .expect("되돌려 받기 시작");
        let mut got = 0;
        let mut read = 0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while got < 30 && tokio::time::Instant::now() < deadline {
            let Ok(Some(frame)) =
                tokio::time::timeout(Duration::from_secs(5), lb.next_frame()).await
            else {
                break;
            };
            got += 1;
            let (w, h) = (frame.buffer.width(), frame.buffer.height());
            let mut rgba = vec![0u8; rgba_len(w, h)];
            write_rgba(frame.buffer.as_ref(), &mut rgba);
            if let Some(c) = TestPattern::read_counter(&rgba, w, h) {
                if lb.sent_at(c).is_some() {
                    read += 1;
                }
            }
        }
        println!("받은 프레임 {got}개, 번호를 읽은 프레임 {read}개");
        assert!(got >= 30, "프레임이 충분히 오지 않음 ({got}개)");
        assert!(read > 0, "받은 프레임에서 번호를 읽지 못함");
    }
}
