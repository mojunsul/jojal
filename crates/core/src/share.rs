//! 통화 중 화면 공유.
//!
//! 연결을 만들 때부터 오디오와 함께 화면 공유용 영상 자리(트랙)를 하나 열어 둔다.
//! 공유하지 않을 때는 그 트랙에 프레임을 넣지 않으므로 영상 데이터는 나가지 않는다.
//! 공유를 시작하면 캡처한 화면을 그 트랙에 넣기만 하면 되어, 연결을 다시 협상(SDP 재교환)하지 않는다.
//!
//! 공유를 켜고 끈 사실은 채팅과 별도인 제어용 데이터 채널(`jojal-control`, 두 쪽이 번호 100으로
//! 미리 약속해 각자 만드는 채널)로 상대에게 알린다.
//! 받는 쪽은 그 알림으로 "공유 중" 화면을 띄우고 닫는다.

use std::sync::{Arc, Mutex};

use anyhow::Result;
use futures_util::StreamExt;
use libwebrtc::video_frame::{BoxVideoFrame, I420Buffer, VideoFrame, VideoRotation};
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_source::VideoResolution;
use libwebrtc::video_stream::native::NativeVideoStream;
use libwebrtc::video_track::RtcVideoTrack;
use serde::{Deserialize, Serialize};

use libwebrtc::audio_source::native::NativeAudioSource;

use crate::capture::{CaptureConfig, CaptureEvent, ScreenCapture};
use crate::share_audio::{OnProblem, RunningShareAudio, ShareAudioFeed};

/// 제어용 데이터 채널 이름.
pub(crate) const CONTROL_LABEL: &str = "jojal-control";
/// 제어용 데이터 채널 번호. 두 쪽이 이 번호로 각자 채널을 만든다(negotiated).
/// 채팅 채널은 libwebrtc가 0, 1, 2…를 자동으로 고르므로 겹치지 않게 크게 잡는다.
pub(crate) const CONTROL_CHANNEL_ID: i32 = 100;
/// 공유 전 영상 소스의 자리 크기 (픽셀). 실제 크기는 첫 화면을 찍을 때 정해진다.
const IDLE_SIZE: u32 = 16;
/// 제어 메시지 최대 크기.
pub(crate) const MAX_CONTROL_BYTES: usize = 4 * 1024;

/// 제어용 데이터 채널로 오가는 메시지 (JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ControlMessage {
    /// 화면 공유를 켜거나 끔. 켤 때는 언제 시작했는지도 알린다 ([`crate::turn`], 옛 앱은 보내지 않는다).
    Share {
        sharing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<u64>,
    },
    /// 이 사람이 먼저 공유하고 있으니 멈춰 달라. 공유하는 두 사람이 서로 이어지지 않아 모를 때,
    /// 둘을 다 보는 사람이 나중에 시작한 쪽에 알린다. 옛 앱은 모르는 종류라 버린다.
    ShareBusy { key: String, since: u64 },
    /// 보내는 사람의 미디어 암호화 키 (16진수 64자). 키 번호는 0~15.
    Key { index: u8, key: String },
    /// 방장이 이 공개키의 참가자를 내보냄 (방장이 보낸 것만 따른다)
    Kick { key: String },
    /// 내 업로드 (화면 공유 포워딩을 누가 맡을지 정하는 근거)
    Uplink {
        bps: u64,
        basis: crate::relay::UplinkBasis,
        relayed: bool,
        /// TURN 중계로만 이어진 참가자들의 공개키 (옛 버전은 보내지 않는다)
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        turn: Vec<String>,
    },
    /// 공유하는 사람이 정한 포워딩 계획. 번호가 클수록 새 계획. 포워더가 없으면 모두에게 직접 보낸다.
    /// (공유 중인 사람이 보낸 것만 따른다)
    Relay {
        epoch: u64,
        forwarder: Option<String>,
        via: Vec<String>,
        short: bool,
    },
    /// 포워더가 공유하는 사람에게: 키프레임을 바로 만들어 달라 (시청자 대신 요청)
    KeyFrame,
    /// 포워더가 공유하는 사람에게: 이 계획대로 넘기기 시작했다. `refused`는 넘기지 못하는 시청자
    /// (코덱이 다르거나 내가 다른 화면을 넘기는 중) — 공유하는 사람이 계속 직접 보낸다.
    Forwarding { epoch: u64, refused: Vec<String> },
    /// 공유하는 사람이 포워더 후보에게: 업로드를 재 보자 (재기 채널로 보내 달라)
    ProbeRequest,
    /// 통화를 끊음. 시그널링 서버로도 알리지만, 서버가 먼저 꺼졌을 때도 바로 알 수 있게 한다.
    Bye,
    /// 후보가 공유하는 사람에게: 재기 채널로 이만큼 보낸다
    ProbeStart { bytes: u64 },
    /// 공유하는 사람이 후보에게: 받은 속도 (bps)
    ProbeResult { bps: u64 },
    /// 공유하는 사람이 시청자에게: 신호가 약해서 이 세로 픽셀로 낮춰 보낸다 (`None`이면 원래대로).
    /// 옛 앱은 모르는 종류라 버린다.
    ShareLowered { height: Option<u32> },
    /// 카메라를 켜거나 끔. 옛 앱은 모르는 종류라 버린다.
    Camera { on: bool },
    /// 카메라를 보는 사람이 켠 사람에게: 이 세로 크기로 보내 달라 (0이면 보내지 말라)
    CameraWant { height: u32 },
    /// 공유하는 사람이 시청자에게: 화면과 함께 소리를 보낸다 (`on`). `Share`보다 먼저 보내고,
    /// 도중에 바뀌면 다시 보낸다. 옛 앱은 모르는 종류라 버린다.
    ShareSound { on: bool },
}

impl ControlMessage {
    pub(crate) fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("제어 메시지는 항상 JSON으로 바뀜")
    }

    /// 모르는 종류나 깨진 메시지는 `None` (새 버전이 보낸 메시지일 수 있어 무시한다).
    pub(crate) fn decode(data: &[u8]) -> Option<Self> {
        if data.len() > MAX_CONTROL_BYTES {
            return None;
        }
        serde_json::from_slice(data).ok()
    }
}

/// 상대가 공유한 화면을 받는 출구.
pub struct RemoteVideo {
    stream: NativeVideoStream,
    life: crate::call::Life,
}

impl std::fmt::Debug for RemoteVideo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteVideo")
    }
}

impl RemoteVideo {
    pub(crate) fn new(track: RtcVideoTrack, life: crate::call::Life) -> Self {
        Self {
            life,
            stream: NativeVideoStream::new(track),
        }
    }

    /// 받아서 푼 다음 프레임. 연결이 끝나면 `None`.
    pub async fn next_frame(&mut self) -> Option<BoxVideoFrame> {
        self.life.until_end(self.stream.next()).await
    }
}

/// 내 화면 공유 상태. [`crate::call::CallHandle`]과 통화 엔진이 함께 쓴다.
pub(crate) struct LocalShare {
    /// 연결마다 만드는 화면 트랙이 프레임을 받는 곳 (통화 내내 하나)
    pub(crate) source: NativeVideoSource,
    /// 연결마다 만드는 공유 소리 트랙이 소리를 받는 곳 (통화 내내 하나)
    pub(crate) audio_source: NativeAudioSource,
    capture: Mutex<Option<ScreenCapture>>,
    /// 첫 화면을 찍으면 시작할 공유 소리 (소리를 켜고 공유했을 때만)
    audio_wanted: Mutex<Option<(ShareAudioFeed, OnProblem)>>,
    audio: Mutex<Option<RunningShareAudio>>,
    /// 지금 공유하고 있는 친구 이름. 있으면 나는 시작할 수 없다 (엔진이 적는다).
    taken_by: Mutex<Option<String>>,
}

impl LocalShare {
    /// tokio 런타임 안에서 불러야 한다 (libwebrtc 영상 소스가 런타임에 작은 태스크를 띄운다).
    pub(crate) fn new() -> Arc<Self> {
        // 화면 공유로 표시하면 libwebrtc가 움직임보다 선명도를 우선한다.
        let source = NativeVideoSource::new(
            VideoResolution {
                width: IDLE_SIZE,
                height: IDLE_SIZE,
            },
            true,
        );
        // libwebrtc(LiveKit)는 첫 프레임이 들어오기 전까지 검은 화면을 1초에 10장씩 넣는다.
        // 공유 전에는 아무것도 보내지 않도록, 아직 연결이 없을 때 작은 검은 프레임 한 장을 넣어 멈춘다.
        source.capture_frame(&VideoFrame {
            rotation: VideoRotation::VideoRotation0,
            timestamp_us: 0,
            frame_metadata: None,
            buffer: I420Buffer::new_black(IDLE_SIZE, IDLE_SIZE),
        });
        Arc::new(Self {
            source,
            audio_source: crate::share_audio::new_source(),
            capture: Mutex::new(None),
            audio_wanted: Mutex::new(None),
            audio: Mutex::new(None),
            taken_by: Mutex::new(None),
        })
    }

    /// 지금 공유하고 있는 친구.
    pub(crate) fn taken_by(&self) -> Option<String> {
        self.taken_by
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn set_taken_by(&self, name: Option<String>) {
        *self.taken_by.lock().unwrap_or_else(|e| e.into_inner()) = name;
    }

    pub(crate) fn is_sharing(&self) -> bool {
        self.capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// 캡처를 시작해 찍은 화면을 트랙에 넣는다. 이미 공유 중이면 먼저 멈춘다.
    ///
    /// `config.audio`이면 첫 화면을 찍은 뒤([`LocalShare::start_audio`]) 소리도 함께 넣는다.
    /// 소리를 녹음하지 못하면 화면은 그대로 보내고 `on_audio_problem`으로 까닭을 알린다
    /// (시작할 때도, 도중에 멈출 때도).
    pub(crate) fn start(
        &self,
        config: CaptureConfig,
        on_event: impl FnMut(CaptureEvent) + Send + 'static,
        on_audio_problem: impl Fn(String) + Send + Sync + 'static,
    ) -> Result<()> {
        self.stop();
        let feed = config
            .audio
            .then(|| ShareAudioFeed::for_target(&config.target));
        // 켜고 싶은 소리를 캡처를 띄우기 전에 적어 둔다: 첫 화면 알림은 캡처를 띄우자마자 올 수
        // 있고, 그때 엔진이 바로 소리를 켠다 (`start_audio`).
        *self.audio_wanted.lock().unwrap_or_else(|e| e.into_inner()) =
            feed.map(|f| (f, Arc::new(on_audio_problem) as OnProblem));
        let source = self.source.clone();
        let capture = ScreenCapture::start(
            config,
            move |frame| {
                source.capture_frame(&VideoFrame {
                    rotation: VideoRotation::VideoRotation0,
                    timestamp_us: frame.timestamp_us,
                    frame_metadata: None,
                    buffer: frame.buffer,
                });
            },
            on_event,
        );
        let capture = match capture {
            Ok(c) => c,
            Err(e) => {
                self.audio_wanted
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                return Err(e);
            }
        };
        // 맥 고르기 화면에서는 창을 고르기 전에 여기까지 온다. 소리는 첫 화면을 찍은 뒤에 시작한다.
        *self.capture.lock().unwrap_or_else(|e| e.into_inner()) = Some(capture);
        Ok(())
    }

    /// 캡처를 멈춘다. 공유 중이었으면 `true`.
    pub(crate) fn stop(&self) -> bool {
        // 소리를 먼저 멈춘다 (버리면 녹음과 넘기기가 멈춘다)
        self.audio_wanted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(self.audio.lock().unwrap_or_else(|e| e.into_inner()).take());
        let taken = self
            .capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        match taken {
            Some(c) => {
                c.stop();
                true
            }
            None => false,
        }
    }

    /// 첫 화면을 찍었을 때 부른다: 소리를 켜고 공유했으면 이제 소리를 넣기 시작한다.
    /// 한 공유에 한 번만 시작한다 (크기가 바뀌어도 다시 시작하지 않음).
    pub(crate) fn start_audio(&self) {
        let wanted = self
            .audio_wanted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let Some((feed, on_problem)) = wanted else {
            return;
        };
        match crate::share_audio::start(feed, self.audio_source.clone(), on_problem.clone()) {
            Ok(running) => {
                *self.audio.lock().unwrap_or_else(|e| e.into_inner()) = Some(running);
            }
            Err(reason) => {
                log::warn!("공유 소리를 보내지 못함: {reason}");
                on_problem(reason);
            }
        }
    }

    /// 이 공유가 소리와 함께 가는지 (첫 화면을 찍기 전이면 갈 예정인지).
    pub(crate) fn has_audio(&self) -> bool {
        let wanted = self.audio_wanted.lock().unwrap_or_else(|e| e.into_inner());
        wanted.is_some() || self.sending_audio()
    }

    /// 공유 소리를 녹음해 보내고 있는지.
    pub(crate) fn sending_audio(&self) -> bool {
        self.audio
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// 지금 캡처 숫자 (공유 중이 아니면 `None`).
    pub(crate) fn counters(&self) -> Option<crate::capture::CaptureSnapshot> {
        self.capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|c| c.counters())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sound_starts_even_when_the_first_picture_comes_at_once() {
        // 통화 엔진은 첫 화면 알림을 받자마자 소리를 켠다 (`start_audio`). 시험 화면은 첫 장이
        // 곧바로 나오므로, 켜고 싶은 소리를 캡처를 띄우기 전에 적어 둬야 한다 (#171, main에서
        // 리눅스 검사가 가끔 "공유 소리가 와야 함 (0개)"로 실패).
        let share = LocalShare::new();
        // 엔진처럼: 캡처 스레드의 알림을 통로로 받아 엔진 태스크에서 소리를 켠다.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let engine = share.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if matches!(ev, CaptureEvent::Started { .. }) {
                    engine.start_audio();
                }
            }
        });
        let mut missed = 0;
        for _ in 0..400 {
            let tx = tx.clone();
            share
                .start(
                    CaptureConfig {
                        target: crate::capture::CaptureTarget::TestPattern {
                            width: 64,
                            height: 64,
                        },
                        fps: 60,
                        audio: true,
                        ..CaptureConfig::default()
                    },
                    move |ev| {
                        let _ = tx.send(ev);
                    },
                    |_| {},
                )
                .unwrap();
            let t = std::time::Instant::now();
            while !share.sending_audio() && t.elapsed() < std::time::Duration::from_millis(300) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            if !share.sending_audio() {
                missed += 1;
            }
            share.stop();
        }
        assert_eq!(missed, 0, "400번 중 {missed}번 소리가 시작되지 않음");
        // 캡처를 띄우지 못하면 적어 둔 소리도 지운다
        let bad = CaptureConfig {
            target: crate::capture::CaptureTarget::TestPattern {
                width: 16,
                height: 16,
            },
            audio: true,
            ..CaptureConfig::default()
        };
        assert!(share.start(bad, |_| {}, |_| {}).is_err());
        share.start_audio();
        assert!(!share.sending_audio());
    }

    #[test]
    fn control_messages_round_trip() {
        // 옛 앱은 since를 보내지 않고, 받으면 모르는 칸이라 무시한다
        for (sharing, since, json) in [
            (true, None, r#"{"type":"share","sharing":true}"#),
            (false, None, r#"{"type":"share","sharing":false}"#),
            (
                true,
                Some(7),
                r#"{"type":"share","sharing":true,"since":7}"#,
            ),
        ] {
            let m = ControlMessage::Share { sharing, since };
            assert_eq!(String::from_utf8(m.encode()).unwrap(), json);
            assert_eq!(ControlMessage::decode(json.as_bytes()), Some(m));
        }
    }

    #[test]
    fn relay_messages_round_trip() {
        let up = ControlMessage::Uplink {
            bps: 12_000_000,
            basis: crate::relay::UplinkBasis::Measured,
            relayed: false,
            turn: vec![],
        };
        assert_eq!(
            String::from_utf8(up.encode()).unwrap(),
            r#"{"type":"uplink","bps":12000000,"basis":"measured","relayed":false}"#
        );
        assert_eq!(ControlMessage::decode(&up.encode()), Some(up));
        let turn = ControlMessage::Uplink {
            bps: 1,
            basis: crate::relay::UplinkBasis::Rough,
            relayed: true,
            turn: vec!["k".repeat(43); 7],
        };
        assert!(turn.encode().len() < MAX_CONTROL_BYTES / 4);
        assert_eq!(ControlMessage::decode(&turn.encode()), Some(turn));
        let plan = ControlMessage::Relay {
            epoch: 3,
            forwarder: Some("a".repeat(43)),
            via: vec!["b".repeat(43); 6],
            short: false,
        };
        // 시청자 7명까지 4KB 안에 들어간다
        assert!(plan.encode().len() < MAX_CONTROL_BYTES / 4);
        assert_eq!(ControlMessage::decode(&plan.encode()), Some(plan));
    }

    #[test]
    fn unknown_or_broken_control_messages_are_ignored() {
        assert_eq!(ControlMessage::decode(br#"{"type":"future_thing"}"#), None);
        assert_eq!(ControlMessage::decode(b"not json"), None);
        assert_eq!(
            ControlMessage::decode(&vec![b' '; MAX_CONTROL_BYTES + 1]),
            None
        );
    }

    #[test]
    fn every_control_message_keeps_its_wire_name() {
        use ControlMessage as C;
        // 옛 버전과 이야기하려면 이름과 칸이 바뀌면 안 된다
        for (message, json) in [
            (
                C::Key {
                    index: 3,
                    key: "ab".into(),
                },
                r#"{"type":"key","index":3,"key":"ab"}"#,
            ),
            (C::Kick { key: "k".into() }, r#"{"type":"kick","key":"k"}"#),
            (
                C::Relay {
                    epoch: 1,
                    forwarder: None,
                    via: vec![],
                    short: true,
                },
                r#"{"type":"relay","epoch":1,"forwarder":null,"via":[],"short":true}"#,
            ),
            (C::KeyFrame, r#"{"type":"key_frame"}"#),
            (
                C::Forwarding {
                    epoch: 2,
                    refused: vec!["k".into()],
                },
                r#"{"type":"forwarding","epoch":2,"refused":["k"]}"#,
            ),
            (C::ProbeRequest, r#"{"type":"probe_request"}"#),
            (
                C::ShareBusy {
                    key: "k".into(),
                    since: 7,
                },
                r#"{"type":"share_busy","key":"k","since":7}"#,
            ),
            (C::Bye, r#"{"type":"bye"}"#),
            (C::Camera { on: true }, r#"{"type":"camera","on":true}"#),
            (
                C::CameraWant { height: 360 },
                r#"{"type":"camera_want","height":360}"#,
            ),
            (
                C::ProbeStart { bytes: 5 },
                r#"{"type":"probe_start","bytes":5}"#,
            ),
            (
                C::ProbeResult { bps: 6 },
                r#"{"type":"probe_result","bps":6}"#,
            ),
        ] {
            assert_eq!(String::from_utf8(message.encode()).unwrap(), json);
            assert_eq!(C::decode(json.as_bytes()), Some(message));
        }
    }

    #[test]
    fn control_message_size_limit_is_exact() {
        let mut data = ControlMessage::Bye.encode();
        data.resize(MAX_CONTROL_BYTES, b' ');
        assert_eq!(ControlMessage::decode(&data), Some(ControlMessage::Bye));
        data.push(b' ');
        assert_eq!(ControlMessage::decode(&data), None);
        assert_eq!(MAX_CONTROL_BYTES, 4096);
    }

    fn pattern(fps: u32) -> CaptureConfig {
        CaptureConfig {
            target: crate::capture::CaptureTarget::TestPattern {
                width: 64,
                height: 64,
            },
            fps,
            ..CaptureConfig::default()
        }
    }

    #[tokio::test]
    async fn sharing_starts_restarts_and_stops() {
        let share = LocalShare::new();
        assert!(!share.is_sharing());
        assert_eq!(share.counters(), None);
        assert!(!share.stop(), "공유 중이 아니면 멈출 것도 없다");

        let (tx, rx) = std::sync::mpsc::channel();
        share
            .start(
                pattern(60),
                move |e| {
                    let _ = tx.send(e);
                },
                |_| {},
            )
            .unwrap();
        assert!(share.is_sharing());
        let wait = std::time::Duration::from_secs(10);
        assert_eq!(
            rx.recv_timeout(wait).unwrap(),
            CaptureEvent::Started {
                width: 64,
                height: 64
            }
        );
        // 시작을 알린 바로 뒤에 장 수를 센다
        while share.counters().unwrap().frames == 0 {
            std::thread::yield_now();
        }

        // 다시 시작하면 앞의 캡처는 끝난다 (알림 통로가 닫힘)
        share.start(pattern(1), |_| {}, |_| {}).unwrap();
        assert!(rx.recv_timeout(wait).is_err());
        assert!(share.is_sharing());
        assert!(share.stop());
        assert!(!share.is_sharing());
        // 시작하지 못하면 공유 중으로 남지 않는다
        assert!(share.start(pattern(0), |_| {}, |_| {}).is_err());
        assert!(!share.is_sharing());
    }
}
