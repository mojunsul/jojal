//! 화면 공유 포워딩(M5): 업로드가 넉넉한 참가자(포워더)가 공유하는 사람의 화면을 받아,
//! 풀지 않고 암호문 그대로 다른 시청자에게 넘긴다.
//!
//! 세 사람의 몫:
//! - 공유하는 사람: 계획을 정해 알리고([`super::Engine::replan`]), 포워더가 넘기기 시작했다고 알려 오면
//!   그 시청자들에게는 직접 보내기를 멈춘다. 포워더가 키프레임을 부탁하면 바로 만든다.
//! - 포워더: 공유하는 사람 화면의 풀기 앞에 탭을 끼워 암호문 프레임을 꺼내고, 인코더 없이 보내는
//!   트랙(PreEncoded)에 넣는다. 시청자에게 가던 내 화면 공유 트랙 자리에 이 트랙을 끼운다(재협상 없음).
//!   이 자리의 내 암호화는 끈다(이미 공유하는 사람의 키로 암호화되어 있다).
//! - 시청자: 포워더에게서 오는 화면 트랙을 공유하는 사람의 키로 풀고, 공유하는 사람의 화면으로 보여 준다.
//!
//! 계획이 바뀌면 공유하는 사람은 먼저 모두에게 다시 직접 보내고, 새 포워더가 시작했다고 알려 온 뒤에
//! 멈춘다. 그래서 교대 중에는 잠깐 두 길로 같이 받을 수는 있어도 화면이 끊기지 않는다.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use libwebrtc::media_stream_track::MediaStreamTrack;
use libwebrtc::native::encoded_tap::{generate_key_frame, EncodedTap};
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::rtp_parameters::RtpCodecParameters;
use libwebrtc::rtp_sender::{RtpSender, VideoEncoderBackend};
use libwebrtc::video_frame::{EncodedFrameType, EncodedVideoCodec, EncodedVideoFrame};
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_source::VideoResolution;
use libwebrtc::video_track::RtcVideoTrack;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::{CallEvent, Engine, PcEvent, RemoteVideo};
use crate::relay::RelayPlan;
use crate::share::ControlMessage;
use jojal_protocol::PublicKey;

/// 공유하는 사람이 키프레임을 이보다 자주 만들지 않는다.
const KEYFRAME_MIN_GAP: Duration = Duration::from_millis(300);
/// 첫 키프레임이 오지 않으면 이만큼 뒤에 다시 부탁한다. 부탁은 [`KEYFRAME_MIN_GAP`]에 걸려 버려질 수 있고,
/// 화면은 저절로 키프레임을 만들지 않아서 한 번 빠지면 끝내 넘기지 못한다.
const KEYFRAME_RETRY: Duration = Duration::from_secs(1);
/// 포워더가 넘기는 트랙의 키프레임 요청을 이 간격으로 본다.
const KEYFRAME_POLL: Duration = Duration::from_millis(50);

/// 탭(libwebrtc 스레드)과 엔진이 같이 보는 포워딩 상태.
#[derive(Default)]
pub(super) struct ForwardSink {
    active: Mutex<Option<ActiveSink>>,
}

struct ActiveSink {
    sharer: PublicKey,
    /// 공유하는 사람 연결의 세대 (엔진에 알릴 때 쓴다)
    generation: u64,
    source: NativeVideoSource,
    /// 첫 키프레임 전에는 넘기지 않는다 (디코더가 못 푼다)
    waiting_key: bool,
    /// 마지막으로 안 크기. 델타 프레임에는 크기가 없을 때가 있어 키프레임의 크기를 이어 쓴다
    /// (크기가 바뀌면 libwebrtc가 인코더를 다시 설정하며 프레임을 버린다).
    size: (u32, u32),
    started_sent: bool,
    events: mpsc::UnboundedSender<(u64, PcEvent)>,
}

impl ForwardSink {
    /// 첫 키프레임을 아직 못 받았는지.
    fn is_waiting(&self) -> bool {
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        active.as_ref().is_some_and(|a| a.waiting_key)
    }

    #[cfg(test)]
    pub(super) fn on_first_keyframe(&self) {
        self.active.lock().unwrap().as_mut().unwrap().waiting_key = false;
    }

    /// 탭이 꺼낸 프레임. libwebrtc 스레드에서 불리므로 패닉하면 안 된다.
    fn on_frame(
        &self,
        from: PublicKey,
        info: libwebrtc::native::encoded_tap::TappedFrameInfo,
        data: &[u8],
    ) {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let Some(a) = guard.as_mut() else { return };
        if a.sharer != from {
            return;
        }
        let Some(codec) = info.codec else { return };
        if a.waiting_key {
            if !info.keyframe {
                return;
            }
            a.waiting_key = false;
        }
        if info.width > 0 && info.height > 0 {
            a.size = (info.width, info.height);
        }
        a.source.capture_encoded_frame(&EncodedVideoFrame {
            codec,
            payload: data,
            timestamp_us: rtp_to_us(info.rtp_timestamp),
            frame_type: if info.keyframe {
                EncodedFrameType::Key
            } else {
                EncodedFrameType::Delta
            },
            resolution: VideoResolution {
                width: a.size.0.max(2),
                height: a.size.1.max(2),
            },
            frame_metadata: None,
        });
        if !a.started_sent {
            a.started_sent = true;
            let _ = a
                .events
                .send((a.generation, PcEvent::ForwardStarted(codec)));
        }
    }
}

/// RTP 시각(90kHz)을 마이크로초로. 패스스루는 순서와 간격만 쓴다.
fn rtp_to_us(rtp: u32) -> i64 {
    rtp as i64 * 100 / 9
}

/// 내가 포워더로 넘기는 중인 것.
pub(super) struct Forwarding {
    pub(super) sharer: PublicKey,
    epoch: u64,
    via: Vec<PublicKey>,
    track: RtcVideoTrack,
    /// 첫 키프레임의 코덱 (그전에는 시청자에게 끼우지 않는다)
    codec: Option<EncodedVideoCodec>,
    keyframe_task: JoinHandle<()>,
}

fn codec_mime(codec: EncodedVideoCodec) -> &'static str {
    match codec {
        EncodedVideoCodec::H264 => "video/H264",
        EncodedVideoCodec::H265 => "video/H265",
        EncodedVideoCodec::VP8 => "video/VP8",
        EncodedVideoCodec::VP9 => "video/VP9",
        EncodedVideoCodec::AV1 => "video/AV1",
        _ => "",
    }
}

/// 이 자리가 `codec`에 맞는 첫 코덱으로 보내게 한다. 협상한 코덱에 없으면 바꾸지 않고 `false`.
fn send_with(sender: &RtpSender, codec: impl Fn(&RtpCodecParameters) -> bool) -> bool {
    let mut params = sender.parameters();
    let Some(i) = params.codecs.iter().position(codec) else {
        return false;
    };
    let wanted = params.codecs[i].payload_type;
    let current = params.encodings.first().and_then(|e| e.codec_payload_type);
    // 목록 맨 앞이 지금 보내는 코덱이다.
    if i == 0 && current.is_none_or(|pt| pt == wanted) {
        return true;
    }
    for enc in &mut params.encodings {
        enc.codec_payload_type = Some(wanted);
    }
    match sender.set_parameters(params) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("화면 코덱 정하기 실패: {e:?}");
            false
        }
    }
}

impl Engine {
    // ───────────── 공유하는 사람 ─────────────

    /// 새 계획을 정했을 때: 포워더가 그대로면 계획에서 빠진 시청자만, 아니면 모두에게 다시 직접 보낸다.
    /// 새로 넘길 시청자는 포워더가 시작했다고 알려 온 뒤에 멈춘다.
    pub(super) fn on_plan_adopted(
        &mut self,
        previous: Option<PublicKey>,
        plan: &RelayPlan<PublicKey>,
    ) {
        let keep: Vec<PublicKey> = match plan {
            RelayPlan::Forward { forwarder, via, .. } if previous == Some(*forwarder) => {
                via.clone()
            }
            _ => vec![],
        };
        let resume: Vec<PublicKey> = self
            .sessions
            .values()
            .filter(|s| s.direct_paused && !keep.contains(&s.peer))
            .map(|s| s.peer)
            .collect();
        for peer in resume {
            self.set_direct_video(&peer, true);
        }
    }

    /// 공유를 멈추면 다음 공유는 다시 직접 보내기부터.
    pub(super) fn resume_all_direct(&mut self) {
        let paused: Vec<PublicKey> = self
            .sessions
            .values()
            .filter(|s| s.direct_paused)
            .map(|s| s.peer)
            .collect();
        for peer in paused {
            self.set_direct_video(&peer, true);
        }
    }

    /// 이 시청자에게 내 화면을 직접 보낼지.
    pub(super) fn set_direct_video(&mut self, peer: &PublicKey, on: bool) {
        let Some(s) = self.sessions.get_mut(peer) else {
            return;
        };
        let Some(sender) = s.video_sender.as_ref() else {
            return;
        };
        let mut params = sender.parameters();
        for enc in &mut params.encodings {
            enc.active = on;
        }
        match sender.set_parameters(params) {
            Ok(()) => s.direct_paused = !on,
            Err(e) => log::warn!("{} 화면 직접 보내기 바꾸기 실패: {e:?}", peer.short()),
        }
    }

    /// 포워더가 넘기기 시작했다고 알려 옴: 넘기는 시청자에게는 직접 보내기를 멈춘다.
    pub(super) fn on_forwarding_ack(&mut self, peer: PublicKey, epoch: u64, refused: Vec<String>) {
        let Some((current, plan)) = self.planner.current() else {
            return;
        };
        let RelayPlan::Forward { forwarder, via, .. } = plan else {
            return;
        };
        if current != epoch || *forwarder != peer || !self.sharing {
            log::debug!("지난 계획({epoch})의 포워딩 알림 무시");
            return;
        }
        let refused: Vec<PublicKey> = refused.iter().filter_map(|r| r.parse().ok()).collect();
        if !refused.is_empty() {
            log::info!(
                "{}가 {}명에게는 넘기지 못해 계속 직접 보냄",
                peer.short(),
                refused.len()
            );
        }
        let pause: Vec<PublicKey> = via
            .iter()
            .filter(|v| !refused.contains(v))
            .copied()
            .collect();
        for v in pause {
            if self.sessions.get(&v).is_some_and(|s| !s.direct_paused) {
                self.set_direct_video(&v, false);
            }
        }
    }

    /// 포워더가 키프레임을 부탁함.
    pub(super) fn on_keyframe_request(&mut self, peer: PublicKey) {
        let is_forwarder = self
            .planner
            .current()
            .and_then(|(_, p)| p.forwarder().copied())
            == Some(peer);
        if !self.sharing || !is_forwarder {
            return;
        }
        let now = Instant::now();
        if self
            .last_keyframe
            .is_some_and(|t| now.duration_since(t) < KEYFRAME_MIN_GAP)
        {
            return;
        }
        if let Some(sender) = self
            .sessions
            .get(&peer)
            .and_then(|s| s.video_sender.as_ref())
        {
            let ok = generate_key_frame(sender);
            log::debug!("포워더 {}의 부탁으로 키프레임 만듦 ({ok})", peer.short());
            self.last_keyframe = Some(now);
        }
    }

    // ───────────── 포워더 ─────────────

    /// 공유하는 친구가 보낸 계획 (이미 검사함)을 따른다.
    pub(super) fn follow_remote_plan(
        &mut self,
        sharer: PublicKey,
        epoch: u64,
        forwarder: Option<PublicKey>,
        via: Vec<PublicKey>,
    ) {
        // 포워더 몫
        if forwarder == Some(self.me) {
            self.start_forwarding(sharer, epoch, via.clone());
        } else if self.forward.as_ref().is_some_and(|f| f.sharer == sharer) {
            self.stop_forwarding();
        }
        // 시청자 몫
        match forwarder {
            Some(f) if f != self.me && via.contains(&self.me) => self.receive_via(f, sharer),
            _ => self.stop_receiving_via(sharer),
        }
    }

    /// 공유하는 친구가 공유를 멈추거나 나감.
    pub(super) fn on_sharer_gone(&mut self, sharer: PublicKey) {
        if self.forward.as_ref().is_some_and(|f| f.sharer == sharer) {
            self.stop_forwarding();
        }
        self.stop_receiving_via(sharer);
    }

    fn start_forwarding(&mut self, sharer: PublicKey, epoch: u64, via: Vec<PublicKey>) {
        let busy = self.sharing || self.forward.as_ref().is_some_and(|f| f.sharer != sharer);
        if busy {
            // 내 화면을 공유 중이거나 다른 사람 화면을 넘기는 중이면 넘길 자리가 없다.
            log::info!("포워더로 정해졌지만 넘길 수 없어 거절함");
            self.send_control(
                &sharer,
                &ControlMessage::Forwarding {
                    epoch,
                    refused: via.iter().map(|v| v.to_string()).collect(),
                },
            );
            return;
        }
        if self.forward.is_none() {
            let Some(generation) = self.sessions.get(&sharer).map(|s| s.generation) else {
                return;
            };
            if !self.ensure_tap(&sharer) {
                log::warn!("{} 화면에 탭을 끼우지 못해 포워딩을 못 함", sharer.short());
                return;
            }
            let source = NativeVideoSource::new_encoded(VideoResolution {
                width: 16,
                height: 16,
            });
            let track = self
                .factory
                .create_video_track("jojal-forward", source.clone());
            *self
                .forward_sink
                .active
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(ActiveSink {
                sharer,
                generation,
                source: source.clone(),
                waiting_key: true,
                size: (0, 0),
                started_sent: false,
                events: self.pc_tx.clone(),
            });
            // 넘기는 트랙의 시청자가 키프레임을 원하면 공유하는 사람에게 부탁한다.
            let events = self.pc_tx.clone();
            let sink = self.forward_sink.clone();
            let keyframe_task = tokio::spawn(async move {
                let mut tick = tokio::time::interval(KEYFRAME_POLL);
                let mut asked = Instant::now();
                loop {
                    tick.tick().await;
                    let again = asked.elapsed() >= KEYFRAME_RETRY && sink.is_waiting();
                    if again {
                        asked = Instant::now();
                    }
                    if (source.take_keyframe_request() || again)
                        && events
                            .send((generation, PcEvent::ForwardKeyFrameWanted))
                            .is_err()
                    {
                        break;
                    }
                }
            });
            self.forward = Some(Forwarding {
                sharer,
                epoch,
                via: vec![],
                track,
                codec: None,
                keyframe_task,
            });
            log::info!("{} 화면을 넘기기 시작 (계획 {epoch})", sharer.short());
            // 첫 키프레임을 바로 받는다.
            self.send_control(&sharer, &ControlMessage::KeyFrame);
        }
        if let Some(f) = self.forward.as_mut() {
            f.epoch = epoch;
            f.via = via;
        }
        if self.forward.as_ref().is_some_and(|f| f.codec.is_some()) {
            let refused = self.apply_forward_targets();
            self.send_control(&sharer, &ControlMessage::KeyFrame);
            self.send_forwarding_ack(refused);
        }
    }

    /// 공유하는 사람의 첫 키프레임을 꺼냄: 이제 시청자 자리에 넘기는 트랙을 끼운다.
    pub(super) fn on_forward_started(&mut self, sharer: PublicKey, codec: EncodedVideoCodec) {
        let Some(f) = self.forward.as_mut() else {
            return;
        };
        if f.sharer != sharer {
            return;
        }
        f.codec = Some(codec);
        let refused = self.apply_forward_targets();
        log::debug!(
            "첫 키프레임({codec:?}) 받음, 넘기는 자리 {}곳, 못 넘김 {}곳",
            self.sessions.values().filter(|s| s.forwarding_to).count(),
            refused.len()
        );
        // 방금 끼운 자리마다 키프레임이 필요하다.
        self.send_control(&sharer, &ControlMessage::KeyFrame);
        self.send_forwarding_ack(refused);
    }

    fn send_forwarding_ack(&self, refused: Vec<PublicKey>) {
        if let Some(f) = &self.forward {
            self.send_control(
                &f.sharer,
                &ControlMessage::Forwarding {
                    epoch: f.epoch,
                    refused: refused.iter().map(|r| r.to_string()).collect(),
                },
            );
        }
    }

    /// 계획의 시청자 자리에 넘기는 트랙을 끼우고, 빠진 자리는 되돌린다. 끼우지 못한 시청자를 돌려준다.
    fn apply_forward_targets(&mut self) -> Vec<PublicKey> {
        let Some(f) = &self.forward else {
            return vec![];
        };
        let Some(codec) = f.codec else { return vec![] };
        let want = codec_mime(codec);
        let via = f.via.clone();
        let track = f.track.clone();
        let mut refused = Vec::new();
        let peers: Vec<PublicKey> = self.sessions.keys().copied().collect();
        for peer in peers {
            let Some(s) = self.sessions.get_mut(&peer) else {
                continue;
            };
            let wanted = via.contains(&peer);
            if wanted == s.forwarding_to {
                continue;
            }
            let Some(sender) = s.video_sender.clone() else {
                if wanted {
                    refused.push(peer);
                }
                continue;
            };
            if wanted {
                // 공유하는 사람의 코덱이 이 연결에서 협상한 코덱에 있어야 그대로 넘길 수 있다.
                if !send_with(&sender, |c| c.mime_type.eq_ignore_ascii_case(want)) {
                    log::info!(
                        "{}와는 {want}를 협상하지 않아서 화면을 넘길 수 없음",
                        peer.short()
                    );
                    refused.push(peer);
                    continue;
                }
                if let Err(e) = sender.set_track(Some(MediaStreamTrack::Video(track.clone()))) {
                    log::warn!("넘기는 트랙 끼우기 실패: {e:?}");
                    refused.push(peer);
                    continue;
                }
                sender.set_video_encoder_backend(VideoEncoderBackend::PreEncoded);
                if let Some(fc) = s
                    .video_sender_cryptor
                    .and_then(|i| s.sender_cryptors.get(i))
                {
                    fc.set_enabled(false);
                }
                s.forwarding_to = true;
            } else {
                Self::restore_screen_sender(s);
            }
        }
        refused
    }

    /// 시청자 자리를 내 화면 공유 트랙으로 되돌린다.
    fn restore_screen_sender(s: &mut super::Session) {
        if !s.forwarding_to {
            return;
        }
        if let Some(sender) = &s.video_sender {
            let track = s.screen_track.clone().map(MediaStreamTrack::Video);
            if let Err(e) = sender.set_track(track) {
                log::warn!("화면 공유 트랙 되돌리기 실패: {e:?}");
            }
            sender.set_video_encoder_backend(VideoEncoderBackend::Auto);
            if let Some(first) = s.first_codec {
                send_with(sender, |c| c.payload_type == first);
            }
        }
        if let Some(fc) = s
            .video_sender_cryptor
            .and_then(|i| s.sender_cryptors.get(i))
        {
            fc.set_enabled(true);
        }
        s.forwarding_to = false;
    }

    pub(super) fn stop_forwarding(&mut self) {
        let Some(f) = self.forward.take() else { return };
        f.keyframe_task.abort();
        let sink = self
            .forward_sink
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        // 통화를 끝내는 중이면 연결을 곧 닫으니 되돌리지 않는다.
        if !self.closing {
            for s in self.sessions.values_mut() {
                Self::restore_screen_sender(s);
            }
        }
        // libwebrtc가 아직 프레임을 들고 있을 수 있어 트랙과 소스는 통화가 끝날 때 버린다.
        self.retired.push(Box::new(f.track));
        if let Some(sink) = sink {
            self.retired.push(Box::new(sink.source));
        }
        log::info!("{} 화면 넘기기를 멈춤", f.sharer.short());
    }

    /// 공유하는 친구 화면의 풀기 앞에 탭을 끼운다 (한 번만).
    fn ensure_tap(&mut self, sharer: &PublicKey) -> bool {
        let sink = self.forward_sink.clone();
        let Some(s) = self.sessions.get_mut(sharer) else {
            return false;
        };
        if s.tap.is_some() {
            return true;
        }
        let Some((index, _)) = &s.video_receiver else {
            return false;
        };
        let Some(cryptor) = s.receiver_cryptors.get(*index) else {
            return false;
        };
        let from = *sharer;
        let tap = EncodedTap::new(move |info, data| sink.on_frame(from, info, data));
        if !tap.attach(cryptor) {
            return false;
        }
        s.tap = Some(tap);
        true
    }

    // ───────────── 시청자 ─────────────

    /// 포워더를 거쳐 받기: 포워더의 화면 트랙을 공유하는 사람의 키로 풀고, 공유하는 사람의 화면으로 보여 준다.
    fn receive_via(&mut self, forwarder: PublicKey, sharer: PublicKey) {
        let sharer_name = self.name(&sharer);
        let Some(s) = self.sessions.get_mut(&forwarder) else {
            return;
        };
        if s.receiving_via == Some(sharer) {
            return;
        }
        let Some((index, receiver)) = s.video_receiver.clone() else {
            return;
        };
        let cryptor =
            self.keys
                .receiver_cryptor(&self.factory, &sharer.to_string(), receiver.clone());
        if let Some(slot) = s.receiver_cryptors.get_mut(index) {
            let old = std::mem::replace(slot, cryptor);
            s.retired_cryptors.push(old);
        }
        s.receiving_via = Some(sharer);
        let life = s.alive.life();
        if let Some(MediaStreamTrack::Video(track)) = receiver.track() {
            self.emit(CallEvent::RemoteVideo {
                name: sharer_name,
                video: RemoteVideo::new(track, life),
            });
        }
        log::info!(
            "{} 화면을 {}를 거쳐 받음",
            sharer.short(),
            forwarder.short()
        );
    }

    /// 포워더를 거쳐 받기를 끝낸다: 그 포워더의 화면 트랙을 다시 그 친구의 키로 푼다.
    fn stop_receiving_via(&mut self, sharer: PublicKey) {
        let forwarders: Vec<PublicKey> = self
            .sessions
            .values()
            .filter(|s| s.receiving_via == Some(sharer))
            .map(|s| s.peer)
            .collect();
        for f in forwarders {
            let Some(s) = self.sessions.get_mut(&f) else {
                continue;
            };
            s.receiving_via = None;
            if let Some((index, receiver)) = s.video_receiver.clone() {
                let cryptor = self
                    .keys
                    .receiver_cryptor(&self.factory, &f.to_string(), receiver);
                if let Some(slot) = s.receiver_cryptors.get_mut(index) {
                    let old = std::mem::replace(slot, cryptor);
                    s.retired_cryptors.push(old);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libwebrtc::native::encoded_tap::TappedFrameInfo;

    #[test]
    fn codec_names_match_the_negotiated_ones() {
        for (codec, mime) in [
            (EncodedVideoCodec::H264, "video/H264"),
            (EncodedVideoCodec::H265, "video/H265"),
            (EncodedVideoCodec::VP8, "video/VP8"),
            (EncodedVideoCodec::VP9, "video/VP9"),
            (EncodedVideoCodec::AV1, "video/AV1"),
        ] {
            assert_eq!(codec_mime(codec), mime);
        }
    }

    #[tokio::test]
    async fn frames_pass_from_the_first_keyframe_of_the_sharer() {
        let key = || jojal_protocol::Identity::generate().unwrap().public_key();
        let (sharer, other) = (key(), key());
        let (events, mut rx) = mpsc::unbounded_channel();
        let sink = ForwardSink::default();
        let frame = |keyframe, width| TappedFrameInfo {
            codec: Some(EncodedVideoCodec::VP8),
            keyframe,
            width,
            height: width / 2,
            rtp_timestamp: 90,
        };
        sink.on_frame(sharer, frame(true, 64), &[0]); // 넘기는 중이 아님
        *sink.active.lock().unwrap() = Some(ActiveSink {
            sharer,
            generation: 7,
            source: NativeVideoSource::new_encoded(VideoResolution {
                width: 16,
                height: 16,
            }),
            waiting_key: true,
            size: (0, 0),
            started_sent: false,
            events,
        });
        let state = || {
            let guard = sink.active.lock().unwrap();
            let a = guard.as_ref().unwrap();
            (a.waiting_key, a.size)
        };
        sink.on_frame(other, frame(true, 64), &[0]);
        sink.on_frame(sharer, frame(false, 64), &[0]);
        let unknown = TappedFrameInfo {
            codec: None,
            ..frame(true, 64)
        };
        sink.on_frame(sharer, unknown, &[0]);
        assert_eq!(state(), (true, (0, 0)));
        assert!(rx.try_recv().is_err());

        sink.on_frame(sharer, frame(true, 64), &[0]);
        assert_eq!(state(), (false, (64, 32)));
        assert!(matches!(
            rx.try_recv(),
            Ok((7, PcEvent::ForwardStarted(EncodedVideoCodec::VP8)))
        ));
        // 크기가 없는 델타 프레임은 앞의 크기를 이어 쓴다
        sink.on_frame(sharer, frame(false, 0), &[0]);
        assert_eq!(state(), (false, (64, 32)));
        assert!(rx.try_recv().is_err(), "시작은 한 번만 알린다");
        // 한쪽만 0인 크기도 믿지 않는다
        for (width, height) in [(80, 0), (0, 80)] {
            let half = TappedFrameInfo {
                width,
                height,
                ..frame(false, 0)
            };
            sink.on_frame(sharer, half, &[0]);
            assert_eq!(state(), (false, (64, 32)));
        }
    }

    #[test]
    fn rtp_clock_is_ninety_thousand_a_second() {
        assert_eq!(rtp_to_us(90_000), 1_000_000);
        assert_eq!(rtp_to_us(3_000), 33_333);
        assert_eq!(rtp_to_us(u32::MAX), 47_721_858_833);
    }
}
