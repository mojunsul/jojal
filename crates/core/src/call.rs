//! 통화 엔진 (1:1과 최대 8명 그룹 통화).
//!
//! 시그널링 서버로 친구를 찾고, libwebrtc로 직접(P2P) 연결해 음성, 화면 공유, 데이터 채널을 주고받는다.
//! 그룹 통화는 방에 있는 친구 모두와 각각 직접 연결하는 메시(mesh)다. 8명이면 기기마다 연결 7개.
//! 화면 공유가 어떻게 붙는지는 [`crate::share`]에 적어 두었다.
//!
//! 흐름:
//! 1. 시그널링 서버의 방에 들어간다.
//! 2. 방에 친구가 있으면(또는 들어오면) 친구마다 연결을 시작한다. 공개키가 더 작은 쪽이 제안(offer)을
//!    보내고 다른 쪽이 응답(answer)한다. 둘 다 동시에 제안하는 충돌을 이렇게 피한다.
//! 3. SDP와 ICE 후보는 신원 키로 서명되어 오가므로, 서버가 인증서 지문을 바꿔치기할 수 없다.
//!    DTLS-SRTP 키는 두 기기 사이에서만 만들어진다.
//! 4. 한 친구와 연결이 끊기면 그 연결만 정리한다. 다시 들어오면 새로 연결한다.
//!
//! 친구 목록에 없는 공개키가 보낸 시그널은 모두 무시한다. 통화 중에 친구가 되면
//! ([`CallHandle::add_friend`]) 그때 연결한다.
//!
//! 시그널링 서버가 꺼져도 이미 연결된 통화는 이어진다. 새로 들어오거나 다시 연결하는 것만 안 된다.

use std::collections::{HashMap, HashSet, VecDeque};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::share_audio::{SHARE_AUDIO_MAX_BITRATE, SHARE_AUDIO_STREAM, SHARE_AUDIO_TRACK};
use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use jojal_protocol::{Identity, PublicKey, SignalBody};
use libwebrtc::audio_frame::AudioFrame;
use libwebrtc::audio_source::native::NativeAudioSource;
use libwebrtc::audio_source::AudioSourceOptions;
use libwebrtc::audio_stream::native::NativeAudioStream;
use libwebrtc::audio_track::RtcAudioTrack;
use libwebrtc::data_channel::{DataChannel, DataChannelInit, DataChannelState};
use libwebrtc::ice_candidate::IceCandidate;
use libwebrtc::media_stream_track::MediaStreamTrack;
use libwebrtc::native::frame_cryptor::FrameCryptor;
use libwebrtc::peer_connection::{
    BitrateSettings, OfferOptions, PeerConnection, PeerConnectionState,
};
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::peer_connection_factory::{
    IceServer, IceTransportsType, PeerConnectionFactory, RtcConfiguration,
};
use libwebrtc::rtp_parameters::{DegradationPreference, RtpParameters};
use libwebrtc::rtp_sender::RtpSender;
use libwebrtc::session_description::{SdpType, SessionDescription};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::audio::Beeper;
use crate::camera::{Camera, CameraProblem};
use crate::capture::{CaptureConfig, CaptureEvent, CaptureSnapshot, CaptureTarget};
use crate::fanout::Outlet;
use crate::media_key::{encode_hex, MediaEncryption, MediaKeys};
use crate::profile::{Friend, Friends};
use crate::quality::{
    encoder_info_from, heard_levels, receiver_video_codecs, screen_codecs, summarize, CallStats,
    EncoderInfo, ShareQuality, ShareSettings, StatsHistory,
};
use crate::weak_signal::{Ladder, Sample};
mod camera;
mod forward;
mod probe;

pub(crate) use camera::CAMERA_TRACK;

/// 화면 공유 트랙의 이름.
const SCREEN_TRACK: &str = "jojal-screen";

use crate::pulse::{heard, Pulse};
use crate::relay::{Planner, RelayPlan, Uplink, UplinkMeter, Viewer};
use crate::share::{ControlMessage, LocalShare, CONTROL_CHANNEL_ID, CONTROL_LABEL};
use crate::signaling::{SignalingClient, SignalingEvent};
use crate::turn::{now_ms, ShareTurn};

pub use crate::share::RemoteVideo;

/// 통화 오디오의 샘플레이트.
pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
/// 통화 오디오의 채널 수 (모노).
pub const AUDIO_CHANNELS: u32 = 1;
/// 오디오 프레임 하나의 길이(10ms)에 들어가는 샘플 수.
pub const AUDIO_FRAME_SAMPLES: usize = (AUDIO_SAMPLE_RATE / 100) as usize;
/// 공유 소리를 보낸 것의 몇 배까지 키울 수 있는지 ([`CallHandle::set_share_volume`]).
pub const MAX_SHARE_VOLUME: f32 = 2.0;

/// 데이터 채널 메시지 최대 크기 (채팅 한 줄).
const MAX_CHAT_BYTES: usize = 4 * 1024;
/// 원격 SDP가 오기 전에 미리 도착한 ICE 후보를 들고 있을 최대 개수.
const MAX_PENDING_CANDIDATES: usize = 200;
/// 연결이 실패했을 때 다시 시도하기까지의 시간.
const RETRY_DELAY: Duration = Duration::from_secs(2);
/// 연결을 시작하고 이 시간 안에 붙지 않으면 처음부터 다시 한다.
/// (시그널이 하나라도 사라지면 영원히 "연결하는 중"에 머물 수 있어서 둔다.)
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// 아직 친구가 아닌 사람이 보낸 시그널을 들고 있을 시간. 그 사이 친구가 되면 바로 이어 쓴다.
/// 상대가 [`CONNECT_TIMEOUT`] 뒤에 새 제안을 보내므로 그보다 조금 짧게 잡는다.
const HELD_FOR: Duration = Duration::from_secs(18);
/// 그런 사람 한 명당 들고 있을 최대 시그널 수와 크기.
const MAX_HELD_SIGNALS: usize = 64;
const MAX_HELD_BYTES: usize = 128 * 1024;

/// STUN/TURN 서버 하나.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IceServerConfig {
    /// 예: `stun:server.example.com:3478`, `turn:server.example.com:3478`
    pub urls: Vec<String>,
    pub username: String,
    pub password: String,
}

/// 소리를 어디서 받고 어디로 내보낼지.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioMode {
    /// 마이크와 스피커. libwebrtc의 에코 제거, 잡음 억제, 자동 음량이 켜진다.
    Device {
        /// 마이크 번호 (`None`이면 기본 장치)
        mic: Option<u16>,
        /// 스피커 번호 (`None`이면 기본 장치)
        speaker: Option<u16>,
    },
    /// 마이크 대신 시험음(0.5초 삐, 0.5초 쉼)을 보내고, 상대 소리는 스피커로 듣는다.
    /// 마이크가 없는 컴퓨터에서 상대에게 소리가 가는지 확인할 때 쓴다.
    Tone {
        /// 시험음 높이 (Hz)
        hz: u32,
        /// 스피커 번호 (`None`이면 기본 장치)
        speaker: Option<u16>,
    },
    /// 장치 없이 코드로 소리를 넣고 받는다 (자동 테스트용).
    /// 보낼 소리는 [`CallHandle::local_audio`], 받은 소리는 [`CallEvent::RemoteAudio`]로 다룬다.
    Synthetic,
}

/// 통화 설정.
#[derive(Debug, Clone)]
pub struct CallConfig {
    /// 시그널링 서버 주소 (`ws://호스트:포트`)
    pub server_url: String,
    /// 방 이름
    pub room: String,
    /// STUN/TURN 서버. 비워 두면 시그널링 서버가 알려 주는 것을 쓴다 (같은 공유기 안이면 없어도 됨)
    pub ice_servers: Vec<IceServerConfig>,
    /// 오디오 입출력 방식
    pub audio: AudioMode,
    /// 화면 공유 화질 (코덱, 비트레이트 상한, 낮추는 방식)
    pub share: ShareSettings,
    /// IP 숨기기: 항상 TURN 서버(서버 PC)를 거쳐서, 친구는 내 IP 대신 TURN 서버 주소만 본다.
    /// `ice_servers`에 `turn:`이나 `turns:` 주소가 있어야 한다. 직접 연결보다 지연이 조금 늘고
    /// TURN 서버의 업로드를 쓴다.
    pub hide_ip: bool,
}

/// 통화 중에 일어나는 일. CLI나 UI가 받아서 보여준다.
#[derive(Debug)]
pub enum CallEvent {
    /// 시그널링 서버의 방에 들어감
    Joined { others_in_room: usize },
    /// 친구가 들어오기를 기다리는 중
    WaitingForFriend,
    /// 친구가 아닌 키가 방에 있음 (연결하지 않음)
    StrangerIgnored { key: PublicKey },
    /// 친구와 연결을 시작함
    Connecting { name: String },
    /// 직접 연결 성공
    Connected { name: String, elapsed: Duration },
    /// 채팅(데이터 채널)을 쓸 수 있음
    ChatReady { name: String },
    /// 채팅 메시지를 받음
    Chat { name: String, text: String },
    /// 친구 소리가 들어오기 시작함 ([`AudioMode::Synthetic`]일 때만, 친구마다)
    RemoteAudio { name: String, audio: RemoteAudio },
    /// 친구가 화면 공유에 함께 보내는 소리 자리가 생김 ([`AudioMode::Synthetic`]일 때만, 친구마다).
    /// 공유하지 않거나 소리를 끄고 공유하면 조용하다.
    RemoteShareAudio { name: String, audio: RemoteAudio },
    /// 친구 화면 공유 영상이 들어올 자리가 생김 (연결마다 한 번).
    /// 친구가 공유를 켜야 프레임이 온다.
    RemoteVideo { name: String, video: RemoteVideo },
    /// 친구 카메라 영상이 들어올 자리가 생김 (연결마다 한 번). 친구가 카메라를 켜야 프레임이 온다.
    RemoteCameraVideo { name: String, video: RemoteVideo },
    /// 친구가 카메라를 켜거나 끔
    RemoteCamera { name: String, on: bool },
    /// 내 카메라가 꺼짐. 내가 껐으면 `problem`이 없다.
    CameraStopped { problem: Option<CameraProblem> },
    /// 친구가 화면 공유를 켜거나 끔. 한 통화에서 한 사람만 공유하므로, 켠 사람은 늘 한 명뿐이다.
    RemoteShare { name: String, sharing: bool },
    /// 친구가 화면과 함께 소리를 보내는지. 공유가 시작될 때는 [`CallEvent::RemoteShare`]보다 먼저 온다.
    /// 옛 앱은 알려 주지 않으므로, 이 알림이 없으면 소리가 있을 수 있다.
    RemoteShareSound { name: String, on: bool },
    /// 내 화면 공유의 첫 화면을 찍음
    ShareStarted { width: u32, height: u32 },
    /// 내 화면 공유 크기가 바뀜 (창 크기를 바꾸는 등)
    ShareResized { width: u32, height: u32 },
    /// 신호가 약해서 이 친구에게 보내는 해상도를 낮춤 (`None`이면 원래대로 돌아옴)
    ShareLowered { name: String, height: Option<u32> },
    /// 공유하는 친구가 신호가 약해서 해상도를 낮춰 보냄 (`None`이면 원래대로 돌아옴)
    RemoteShareLowered { name: String, height: Option<u32> },
    /// 내 화면 공유가 멈춤. 내가 멈췄으면 `reason`이 없다. 다른 친구가 먼저 시작했을 때도 온다.
    ShareStopped { reason: Option<String> },
    /// 친구가 방에서 나가거나 통화를 끊음
    PeerLeft { name: String },
    /// 연결이 끊김 (다시 시도함)
    ConnectionLost { name: String, reason: String },
    /// 방장이 정해지거나 바뀜. 방장은 방에 가장 먼저 들어온 사람이고 친구를 내보낼 수 있다.
    Host { name: String, me: bool },
    /// 방장이 친구를 내보냄 (그 친구와 연결을 끊고 이번 통화에서는 다시 잇지 않음)
    PeerKicked { name: String, by: String },
    /// 친구를 차단함 (연결을 끊고 다시 잇지 않음)
    PeerBlocked { name: String },
    /// 화면 공유 포워딩 계획이 정해지거나 바뀜. 포워더가 정해지면 공유하는 사람은 포워더에게 보내고,
    /// 포워더가 받은 화면을 풀지 않고 `via`에게 넘긴다. 포워더를 거쳐 오는 화면은 공유하는 사람
    /// 이름의 [`CallEvent::RemoteVideo`]로 한 번 더 온다.
    RelayPlan {
        /// 공유하는 사람
        sharer: String,
        /// 내가 공유하는 사람인지
        me_sharing: bool,
        /// 대신 보낼 참가자 (없으면 모두에게 직접)
        forwarder: Option<String>,
        /// 포워더가 대신 보낼 시청자
        via: Vec<String>,
        /// 내가 포워더인지
        me_forwarding: bool,
        /// 포워딩을 써도 업로드가 모자라 화질이 낮아질 수 있음
        short: bool,
    },
    /// 시그널링 서버와 끊김. 이어진 친구들과는 계속 통화하고, 저절로 다시 붙는다. 그동안은 새로 들어오거나
    /// 다시 연결할 수 없다.
    ServerLost,
    /// 시그널링 서버와 다시 붙음
    ServerBack,
    /// 참고할 만한 문제
    Warning(String),
    /// 통화 엔진이 멈춤 (시그널링 서버 연결이 끊기거나 방장이 나를 내보냄)
    Stopped { reason: String },
}

/// 코드로 소리를 넣는 입구 ([`AudioMode::Synthetic`] 전용).
#[derive(Clone)]
pub struct LocalAudio {
    source: NativeAudioSource,
}

impl LocalAudio {
    /// 48kHz 모노 샘플을 넣는다. 10ms(480개) 단위로 넣는 것이 가장 좋다.
    pub async fn push(&self, samples: &[i16]) -> Result<()> {
        let frame = AudioFrame {
            data: samples.into(),
            sample_rate: AUDIO_SAMPLE_RATE,
            num_channels: AUDIO_CHANNELS,
            samples_per_channel: samples.len() as u32,
        };
        self.source
            .capture_frame(&frame)
            .await
            .map_err(|e| anyhow!("오디오 프레임 넣기 실패: {e:?}"))
    }
}

/// 상대 소리를 받는 출구 ([`AudioMode::Synthetic`] 전용).
pub struct RemoteAudio {
    stream: NativeAudioStream,
    life: Life,
}

impl std::fmt::Debug for RemoteAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteAudio")
    }
}

impl RemoteAudio {
    /// 다음 10ms 프레임(48kHz 모노). 연결이 끝나면 `None`.
    pub async fn next_frame(&mut self) -> Option<Vec<i16>> {
        let frame = self.life.until_end(self.stream.next()).await?;
        Some(frame.data.to_vec())
    }
}

/// 친구와의 연결이 살아 있는 동안 [`Session`]이 쥐고 있는 것.
///
/// libwebrtc의 받는 줄은 연결을 닫아도 끝났다고 알려 주지 않는다. 읽는 쪽이 영원히 기다리면 그것이
/// 트랙과 통화 엔진을 붙잡아 통화마다 스레드와 메모리가 남는다 (#238). 그래서 연결이 사라지면
/// 읽는 쪽도 끝나게 한다.
#[derive(Default)]
struct Alive(tokio::sync::watch::Sender<()>);

impl Alive {
    fn life(&self) -> Life {
        Life(self.0.subscribe())
    }
}

/// [`Alive`]가 살아 있는지 보는 쪽.
pub(crate) struct Life(tokio::sync::watch::Receiver<()>);

impl Life {
    /// `next`를 기다리되, 연결이 끝나면 `None`.
    pub(crate) async fn until_end<T>(
        &mut self,
        next: impl std::future::Future<Output = Option<T>>,
    ) -> Option<T> {
        tokio::select! {
            biased;
            // 보내는 쪽은 값을 바꾸지 않으므로, 이 줄이 끝나는 것은 Alive가 사라졌을 때뿐이다.
            _ = self.0.changed() => None,
            got = next => got,
        }
    }
}

/// 진행 중인 통화를 조종하는 손잡이.
pub struct CallHandle {
    commands: mpsc::UnboundedSender<Command>,
    local_audio: Option<LocalAudio>,
    share: Arc<LocalShare>,
    camera: Arc<camera::LocalCamera>,
    encoders: EncoderInfo,
    task: Option<JoinHandle<()>>,
}

enum Command {
    SendText(String),
    SetMuted(bool),
    /// 이제 캡처를 띄운다. 앞선 캡처가 남긴 알림은 이보다 먼저 온다.
    ShareOpening {
        /// macOS 고르기 화면을 띄우는지. 고르는 동안은 아직 공유가 아니라서, 첫 화면을 찍은 뒤에 알린다.
        picking: bool,
    },
    /// 받은 공유 소리를 얼마나 크게 들을지
    SetShareVolume(f32),
    /// 내 화면 공유가 켜지거나 꺼짐 (상대에게 알리기)
    ShareChanged {
        sharing: bool,
        /// 켰을 때의 fps (보내는 최대 프레임 수로 쓴다)
        fps: Option<u32>,
        reason: Option<String>,
    },
    /// 내 카메라를 켬
    CameraOn,
    /// 내 카메라를 끔
    CameraOff,
    /// 몇 번째로 켠 카메라가 스스로 멈춤 (뽑힘 등)
    CameraFailed(u64, CameraProblem),
    /// 이 친구의 카메라를 이 세로 크기로 보고 있음 (0이면 보지 않음)
    CameraView(PublicKey, u32),
    /// 통계 읽기
    Stats(oneshot::Sender<Vec<PeerStats>>),
    /// 참가자별 업로드 읽기
    Uplinks(oneshot::Sender<Vec<PeerUplink>>),
    /// 캡처 스레드가 알린 일
    Capture(CaptureEvent),
    /// 공유 소리를 녹음하지 못함 (까닭)
    ShareAudioProblem(String),
    /// 방장이 친구를 내보냄
    Kick(PublicKey),
    /// 친구를 차단함
    Block(PublicKey),
    /// 통화 중에 새로 친구가 됨
    AddFriend(Friend),
    HangUp,
}

impl CallHandle {
    /// 데이터 채널로 채팅 메시지를 보낸다.
    pub fn send_text(&self, text: impl Into<String>) -> Result<()> {
        self.commands
            .send(Command::SendText(text.into()))
            .map_err(|_| anyhow!("통화가 이미 끝남"))
    }

    /// 내 소리를 끄거나 다시 켠다. 꺼 두면 상대에게는 조용한 소리만 간다.
    ///
    /// 연결 전에 꺼 두면 연결된 뒤에도 꺼진 채로 시작한다.
    pub fn set_muted(&self, muted: bool) -> Result<()> {
        self.commands
            .send(Command::SetMuted(muted))
            .map_err(|_| anyhow!("통화가 이미 끝남"))
    }

    /// 친구들이 화면과 함께 보내는 소리를 나에게 얼마나 크게 들려줄지. 1.0은 보낸 그대로, 0.0은 안 들림,
    /// 2.0([`MAX_SHARE_VOLUME`])은 두 배다. 목소리와 다른 사람에게 들리는 것은 그대로다.
    ///
    /// 이 통화 동안 남는다. 나중에 공유를 시작한 사람과 다시 이어진 사람에게도 쓴다.
    pub fn set_share_volume(&self, volume: f32) -> Result<()> {
        self.commands
            .send(Command::SetShareVolume(volume))
            .map_err(|_| anyhow!("통화가 이미 끝남"))
    }

    /// 친구를 방에서 내보낸다. 내가 방장일 때만 된다 (아니면 [`CallEvent::Warning`]).
    /// 모두가 그 친구와 연결을 끊고, 이번 통화에서는 다시 잇지 않는다.
    pub fn kick(&self, key: PublicKey) -> Result<()> {
        self.commands
            .send(Command::Kick(key))
            .map_err(|_| anyhow!("통화가 이미 끝남"))
    }

    /// 친구를 차단한다: 연결을 끊고 이번 통화에서 다시 잇지 않는다.
    /// 다음 통화에도 차단하려면 [`crate::profile::Friends::block`]으로 저장한다.
    pub fn block(&self, key: PublicKey) -> Result<()> {
        self.commands
            .send(Command::Block(key))
            .map_err(|_| anyhow!("통화가 이미 끝남"))
    }

    /// 통화 중에 새로 친구가 된 사람을 알려 준다. 이미 방에 있으면 바로 연결한다.
    pub fn add_friend(&self, name: &str, key: PublicKey) -> Result<()> {
        self.commands
            .send(Command::AddFriend(Friend {
                name: name.to_owned(),
                key,
                color: None,
            }))
            .map_err(|_| anyhow!("통화가 이미 끝남"))
    }

    /// 화면 공유를 시작한다. 이미 공유 중이면 새 설정으로 바꾼다.
    ///
    /// 한 통화에서 한 사람만 공유할 수 있어서, 다른 친구가 공유하고 있으면 오류다.
    /// 거의 동시에 시작해 밀리면 저절로 멈추고 [`CallEvent::ShareStopped`]로 까닭을 알린다.
    ///
    /// 캡처를 시작하지 못하면(권한 없음, 없는 창 번호 등) 바로 오류를 돌려준다.
    /// 연결 전에 시작해도 되고, 연결되면 상대에게 바로 보인다.
    /// 캡처 객체를 만드는 동안 잠깐 막힐 수 있으니 UI 스레드가 아닌 곳에서 부르는 것이 좋다.
    pub fn start_share(&self, config: CaptureConfig) -> Result<()> {
        if let Some(name) = self.share.taken_by() {
            bail!("{name} 님이 공유하고 있어요");
        }
        log::info!(
            "화면 공유 시작: {}, {}fps",
            config.target.label(),
            config.fps
        );
        let tx = self.commands.clone();
        let audio_tx = self.commands.clone();
        let fps = config.fps;
        let picking = config.target == CaptureTarget::Picker;
        let _ = self.commands.send(Command::ShareOpening { picking });
        let was_sharing = self.share.is_sharing();
        let started = self.share.start(
            config,
            move |ev| {
                let _ = tx.send(Command::Capture(ev));
            },
            move |reason| {
                let _ = audio_tx.send(Command::ShareAudioProblem(reason));
            },
        );
        if let Err(e) = started {
            if was_sharing {
                // 앞의 공유는 이미 멈췄다. 알리지 않으면 아무도 공유하지 못한다.
                let _ = self.commands.send(Command::ShareChanged {
                    sharing: false,
                    fps: None,
                    reason: None,
                });
            }
            return Err(e);
        }
        self.commands
            .send(Command::ShareChanged {
                sharing: true,
                fps: Some(fps),
                reason: None,
            })
            .map_err(|_| anyhow!("통화가 이미 끝남"))
    }

    /// 화면 공유를 멈춘다. 공유 중이 아니면 아무 일도 하지 않는다.
    pub fn stop_share(&self) {
        if self.share.stop() {
            let _ = self.commands.send(Command::ShareChanged {
                sharing: false,
                fps: None,
                reason: None,
            });
        }
    }

    /// 켜 둔 카메라를 통화에 이어 친구들에게 보낸다. 이미 보내던 카메라가 있으면 바꾼다.
    ///
    /// 연결 전에 불러도 되고, 연결되면 상대에게 바로 보인다.
    pub fn start_camera(&self, camera: Camera) -> Result<()> {
        let tx = self.commands.clone();
        self.camera.start(camera, move |number, problem| {
            let _ = tx.send(Command::CameraFailed(number, problem));
        });
        self.commands
            .send(Command::CameraOn)
            .map_err(|_| anyhow!("통화가 이미 끝남"))
    }

    /// 카메라를 끈다 (카메라를 놓고, 친구들에게 알린다). 꺼져 있으면 아무 일도 하지 않는다.
    pub fn stop_camera(&self) {
        if self.camera.stop() {
            let _ = self.commands.send(Command::CameraOff);
        }
    }

    /// 지금 내 카메라를 보내고 있는지.
    pub fn is_camera_on(&self) -> bool {
        self.camera.is_on()
    }

    /// 이 친구의 카메라를 화면에 몇 픽셀 높이로 그리는지 알려 준다. 친구는 그만큼만 보낸다.
    /// 0이면 보지 않는 것이라 보내지 않는다. 알려 주지 않으면 360p로 부탁한다.
    pub fn set_camera_view(&self, friend: PublicKey, pixels: u32) {
        let _ = self.commands.send(Command::CameraView(
            friend,
            crate::camera::plan::view_for(pixels),
        ));
    }

    /// 친구별 화면 공유 숫자 (해상도, fps, 비트레이트, 인코더, 업로드 여유). 이름 순.
    /// 연결이 없으면 빈 목록. 비트레이트는 지난번에 부른 뒤로의 평균이다.
    pub async fn stats(&self) -> Result<Vec<PeerStats>> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::Stats(tx))
            .map_err(|_| anyhow!("통화가 이미 끝남"))?;
        rx.await.map_err(|_| anyhow!("통화가 이미 끝남"))
    }

    /// 참가자별 업로드 (나 먼저, 그다음 이름 순). 아직 모르는 사람은 `uplink`가 비어 있다.
    /// 2초마다 재고, 바뀌면 서로 알려 준다.
    pub async fn uplinks(&self) -> Result<Vec<PeerUplink>> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::Uplinks(tx))
            .map_err(|_| anyhow!("통화가 이미 끝남"))?;
        rx.await.map_err(|_| anyhow!("통화가 이미 끝남"))
    }

    /// 이 통화가 쓰는 화면 공유 코덱 후보 (먼저 고르는 순서).
    pub fn video_encoders(&self) -> &EncoderInfo {
        &self.encoders
    }

    /// 지금 내 화면을 공유하고 있는지.
    pub fn is_sharing(&self) -> bool {
        self.share.is_sharing()
    }

    /// 내 화면 캡처 숫자 (공유 중이 아니면 `None`).
    pub fn share_counters(&self) -> Option<CaptureSnapshot> {
        self.share.counters()
    }

    /// 코드로 소리를 넣는 입구 ([`AudioMode::Synthetic`]일 때만 있음).
    pub fn local_audio(&self) -> Option<LocalAudio> {
        self.local_audio.clone()
    }

    /// 상대에게 종료를 알리고 통화를 끝낸다.
    pub async fn hang_up(mut self) {
        self.share.stop();
        self.camera.stop();
        let _ = self.commands.send(Command::HangUp);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for CallHandle {
    fn drop(&mut self) {
        // 손잡이를 버리면 캡처 스레드와 카메라도 멈춘다.
        self.share.stop();
        self.camera.stop();
    }
}

/// 친구 한 명과의 연결 통계.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PeerStats {
    pub name: String,
    pub stats: CallStats,
    /// 이 친구가 보내는 소리·영상의 종단 간 암호화 풀기 상태
    pub encryption: MediaEncryption,
}

/// 참가자 한 명의 업로드.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerUplink {
    pub name: String,
    pub me: bool,
    pub uplink: Option<Uplink>,
}

/// TURN(서버 PC)을 거치는 화면 공유의 세로 크기 상한 (#61)
const TURN_MAX_HEIGHT: u32 = 720;
/// TURN을 거치는 화면 공유의 비트레이트 상한
const TURN_MAX_BITRATE_BPS: u64 = 1_500_000;
/// 업로드나 CPU가 모자라서 화면의 상한을 내렸으면 이만큼은 다시 올리지 않는다 (#247).
/// 풀리자마자 올리면 또 모자라서 오르내리기만 한다.
const CAP_REST: Duration = Duration::from_secs(60);
/// 업로드를 직접 정하지 않았을 때, 대역폭 때문에 화질을 낮추는 것이 이만큼 이어지면 업로드가 모자라다고 본다.
const LIMITED_FOR: Duration = Duration::from_secs(6);

/// 서버와도 끊기고 이어진 친구도 없을 때, 통화를 끝내기 전에 이만큼 다시 시도한다 (#236).
const STRANDED_FOR: Duration = Duration::from_secs(180);
/// 의심스러운 연결에 패킷이 오는지 보는 간격
const WATCH_INTERVAL: Duration = Duration::from_millis(500);
/// 이렇게 촘촘히 보는 시간
const WATCH_FOR: Duration = Duration::from_secs(12);
/// 방에 있는 친구의 연결이 조용하면 끊긴 것으로 보기 전에 더 기다려 주는 시간.
/// 와이파이가 바뀐 연결은 5초쯤이면 스스로 돌아온다.
const PRESENT_PATIENCE: Duration = Duration::from_secs(5);

/// 내 화면을 대신 보내는 친구가 조용하면 바꾸기 전에 더 기다려 주는 시간. 1~2초 끊긴 것으로는 바꾸지 않는다.
const FORWARDER_PATIENCE: Duration = Duration::from_secs(1);
/// 그렇게 바꾼 뒤 이만큼은 그 친구에게 다시 맡기지 않는다.
const UNSTEADY_FOR: Duration = Duration::from_secs(30);

/// 내 업로드를 재는 간격
const UPLINK_INTERVAL: Duration = Duration::from_secs(2);
/// 화면 공유 중 친구 연결마다 해상도 단계를 다시 보는 간격 (#167). 신호를 바로 따라가도록 짧게.
const SHARE_LINK_INTERVAL: Duration = Duration::from_secs(1);
/// 바뀌지 않아도 이만큼 지나면 내 업로드를 다시 알린다.
const UPLINK_REFRESH: Duration = Duration::from_secs(20);
/// 공유를 시작하고 이만큼은 대략 값으로 포워딩을 정하지 않는다 (처음엔 혼잡 제어가 낮게 시작한다).
const PLAN_WARMUP: Duration = Duration::from_secs(15);

/// 내 컴퓨터의 오디오 장치 이름들.
#[derive(Debug, Clone, Default)]
pub struct AudioDevices {
    pub microphones: Vec<String>,
    pub speakers: Vec<String>,
}

/// 대역폭이 모자라기 시작한 시각. 계속 모자라면 처음 시각을 남기고, 넉넉해지면 지운다.
fn limited_since(limited: bool, since: Option<Instant>, now: Instant) -> Option<Instant> {
    limited.then(|| since.unwrap_or(now))
}

/// 마이크와 스피커 목록을 읽는다.
pub fn list_audio_devices() -> Result<AudioDevices> {
    let factory = PeerConnectionFactory::default();
    if !factory.acquire_platform_adm() {
        bail!("오디오 장치를 열 수 없음");
    }
    let count = |n: i16| u16::try_from(n.max(0)).unwrap_or(0);
    let devices = AudioDevices {
        microphones: (0..count(factory.recording_devices()))
            .map(|i| factory.recording_device_name(i))
            .collect(),
        speakers: (0..count(factory.playout_devices()))
            .map(|i| factory.playout_device_name(i))
            .collect(),
    };
    factory.release_platform_adm();
    Ok(devices)
}

/// 시그널링 서버에 접속하고 통화 엔진을 시작한다.
///
/// 서버 접속이나 오디오 장치 준비가 실패하면 바로 오류를 돌려준다. 그 뒤의 일은 이벤트로 알린다.
pub async fn start_call(
    identity: Arc<Identity>,
    friends: Friends,
    mut config: CallConfig,
) -> Result<(CallHandle, mpsc::UnboundedReceiver<CallEvent>)> {
    if config.hide_ip && !has_turn_server(&config.ice_servers) {
        bail!("IP 숨기기는 TURN 서버가 있어야 해요 (예: --ice turn:서버PC주소:3478 --ice-username ... --ice-password ...)");
    }
    let factory = PeerConnectionFactory::default();
    let mut tone_task: Option<JoinHandle<()>> = None;
    let (audio, local_audio) = match &config.audio {
        AudioMode::Device { mic, speaker } => {
            if !factory.acquire_platform_adm() {
                bail!("오디오 장치를 열 수 없음 (마이크나 스피커가 연결되어 있는지 확인)");
            }
            factory.set_adm_recording_enabled(true);
            factory.set_adm_playout_enabled(true);
            if let Some(i) = mic {
                if !factory.set_recording_device(*i) {
                    factory.release_platform_adm();
                    bail!("마이크 {i}번을 쓸 수 없음 (`jojal devices`로 번호 확인)");
                }
            }
            if let Some(i) = speaker {
                if !factory.set_playout_device(*i) {
                    factory.release_platform_adm();
                    bail!("스피커 {i}번을 쓸 수 없음 (`jojal devices`로 번호 확인)");
                }
            }
            (EngineAudio::Device, None)
        }
        AudioMode::Tone { hz, speaker } => {
            if !factory.acquire_platform_adm() {
                bail!("오디오 장치를 열 수 없음 (스피커가 연결되어 있는지 확인)");
            }
            // 마이크는 열지 않고 스피커만 쓴다.
            factory.set_adm_recording_enabled(false);
            factory.set_adm_playout_enabled(true);
            if let Some(i) = speaker {
                if !factory.set_playout_device(*i) {
                    factory.release_platform_adm();
                    bail!("스피커 {i}번을 쓸 수 없음 (`jojal devices`로 번호 확인)");
                }
            }
            let source = NativeAudioSource::new(
                AudioSourceOptions {
                    echo_cancellation: false,
                    noise_suppression: false,
                    auto_gain_control: false,
                },
                AUDIO_SAMPLE_RATE,
                AUDIO_CHANNELS,
                100,
            );
            let pump = LocalAudio {
                source: source.clone(),
            };
            let hz = *hz as f32;
            tone_task = Some(tokio::spawn(async move {
                let mut beeper = Beeper::new(hz);
                let mut tick = tokio::time::interval(Duration::from_millis(10));
                loop {
                    tick.tick().await;
                    if pump.push(&beeper.next_frame()).await.is_err() {
                        break;
                    }
                }
            }));
            (EngineAudio::Tone(source), None)
        }
        AudioMode::Synthetic => {
            let options = AudioSourceOptions {
                echo_cancellation: false,
                noise_suppression: false,
                auto_gain_control: false,
            };
            let source = NativeAudioSource::new(options, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS, 100);
            (
                EngineAudio::Synthetic(source.clone()),
                Some(LocalAudio { source }),
            )
        }
    };

    let joined =
        match SignalingClient::stay(&config.server_url, &config.room, identity.clone()).await {
            Ok(j) => {
                // 직접 준 것이 없으면 시그널링 서버가 알려 준 것을 쓴다.
                if config.ice_servers.is_empty() {
                    config.ice_servers.clone_from(&j.ice);
                }
                j
            }
            Err(e) => {
                if let Some(t) = tone_task {
                    t.abort();
                }
                if audio.uses_platform_adm() {
                    factory.release_platform_adm();
                }
                return Err(e);
            }
        };

    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (pc_tx, pc_rx) = mpsc::unbounded_channel();
    let share = LocalShare::new();
    let camera = camera::LocalCamera::new();
    let encoders = encoder_info_from(&factory);
    log::info!("영상 인코더: {encoders:?}");
    let engine = Engine::new(
        &identity,
        friends,
        &config,
        EngineParts {
            factory,
            audio,
            signaling: joined.client,
            share: share.clone(),
            camera: camera.clone(),
            encoders: encoders.clone(),
            tone_task,
            pc_tx,
            events: events_tx,
        },
    )?;
    let task = tokio::spawn(engine.run(joined.peers, joined.events, cmd_rx, pc_rx));
    Ok((
        CallHandle {
            commands: cmd_tx,
            local_audio,
            share,
            camera,
            encoders,
            task: Some(task),
        },
        events_rx,
    ))
}

enum EngineAudio {
    Device,
    Tone(NativeAudioSource),
    Synthetic(NativeAudioSource),
}

impl EngineAudio {
    /// 운영체제 오디오 장치(스피커 등)를 잡고 있는지.
    fn uses_platform_adm(&self) -> bool {
        matches!(self, EngineAudio::Device | EngineAudio::Tone(_))
    }
}

/// libwebrtc 콜백에서 엔진으로 넘어오는 일. 콜백은 다른 스레드에서 불리므로 채널로 넘긴다.
enum PcEvent {
    /// 업로드 재기 채널로 받은 조각 (바이트 수)
    ProbeData(usize),
    /// 포워딩: 공유하는 사람의 첫 키프레임을 꺼냄 (이 코덱으로)
    ForwardStarted(libwebrtc::video_frame::EncodedVideoCodec),
    /// 포워딩: 내가 넘기는 시청자 중 누군가 키프레임을 원함
    ForwardKeyFrameWanted,
    Candidate {
        mid: String,
        mline_index: i32,
        candidate: String,
    },
    State(PeerConnectionState),
    DataChannel(DataChannel),
    DataChannelOpen,
    Message(Vec<u8>),
    ControlOpen,
    ControlMessage(Vec<u8>),
    Track {
        track: MediaStreamTrack,
        /// 화면 공유 소리 트랙인지 ([`SHARE_AUDIO_STREAM`] 스트림에 속함)
        share: bool,
        /// 카메라 트랙인지 ([`camera::STREAM`] 스트림에 속함)
        camera: bool,
    },
}

/// 원격 SDP보다 먼저 온 ICE 후보.
struct PendingCandidate {
    session: String,
    mid: String,
    mline_index: i32,
    candidate: String,
}

/// 친구 한 명과의 연결 하나. 그룹 통화에서는 방의 친구마다 하나씩 있다(메시).
struct Session {
    /// 내 화면과 카메라를 받아 이 친구에게 보내는 곳. 연결과 함께 사라진다.
    outlets: Vec<Arc<Outlet>>,
    /// 이 연결로 받는 소리와 영상을 읽는 쪽이 함께 끝나게 한다
    alive: Alive,
    generation: u64,
    peer: PublicKey,
    pc: PeerConnection,
    offerer: bool,
    /// 원격 SDP를 받은 상대 세션 (받기 전에는 None)
    remote_session: Option<String>,
    data_channel: Option<DataChannel>,
    /// 화면 공유 켜고 끄기를 알리는 데이터 채널
    control_channel: Option<DataChannel>,
    /// 업로드 재기 채널
    probe_channel: Option<DataChannel>,
    /// 이 친구가 보내는 재기를 받는 중
    probe_rx: Option<probe::ProbeRx>,
    /// 내 소리 트랙 (음소거할 때 끈다)
    local_track: Option<RtcAudioTrack>,
    /// 내 화면 공유 영상을 보내는 곳 (화질 설정에 쓴다)
    video_sender: Option<RtpSender>,
    /// 내 카메라를 보내는 곳. 상대가 카메라를 모르는 옛 앱이면 없다.
    camera_sender: Option<RtpSender>,
    /// 카메라 영상 자리의 이름. 통계에서 화면과 구별하는 데 쓴다.
    camera_mid: Option<String>,
    /// 상대가 부탁한 내 카메라의 세로 크기. 부탁받기 전에는 보내지 않는다 (옛 앱은 부탁하지 않는다).
    camera_want: Option<u32>,
    /// 내가 이 친구에게 마지막으로 부탁한 카메라 크기
    camera_asked: Option<u32>,
    /// 이 연결에 마지막으로 정해 둔 내 카메라의 크기
    camera_sending: Option<camera::Applied>,
    /// 화면을 공유하는데 이 연결의 업로드 여유가 적은지
    camera_tight: bool,
    /// 상대 카메라 자리를 이미 UI에 넘겼는지
    remote_camera_sent: bool,
    /// 화면 공유 소리를 보내는 자리 (비트레이트 상한을 정할 때 쓴다)
    share_audio_sender: Option<RtpSender>,
    /// 이 친구가 화면과 함께 보내는 소리 (들려줄 크기를 바꿀 때 쓴다)
    share_audio: Option<RtcAudioTrack>,
    /// 상대 화면 영상 자리를 이미 UI에 넘겼는지
    remote_video_sent: bool,
    /// 비트레이트 계산용 지난 통계
    stats_history: StatsHistory,
    /// 신호가 약할 때 낮출 해상도 단계 (공유 중에만)
    ladder: Option<Ladder>,
    /// 여유를 보고 정해 둔 화면의 비트레이트 상한 (bps, 아직 정하지 않았으면 0)
    share_cap: u64,
    /// 업로드나 CPU가 모자라서 그 상한을 내린 마지막 때
    share_short: Option<Instant>,
    /// 해상도 단계 판단용 지난 통계 (앱이 읽는 숫자와 따로 둔다)
    ladder_history: StatsHistory,
    /// 업로드 재기용 지난 보낸 바이트
    uplink_history: crate::quality::PathHistory,
    /// 이 친구와 TURN 중계(서버 PC)로만 이어졌는지 (2초마다 다시 본다)
    relayed: bool,
    /// 이 친구에게서 패킷이 오고 있는지
    pulse: Pulse,
    /// 서버는 이 친구와 끊겼다고 하지만 연결은 살아 있어 통화를 이어 가는 중
    away: bool,
    /// 상대 쪽 연결이 이미 끝났을 수 있어 지켜보기 시작한 시각
    doubt: Option<Instant>,
    /// 얼마 전에 끊긴 적이 있어 이때까지 내 화면을 대신 보내 달라고 하지 않는다
    unsteady_until: Option<Instant>,
    started: Instant,
    connected: bool,
    /// 내 송신 트랙의 암호화 (키를 바꿀 때 번호를 바꾼다)
    sender_cryptors: Vec<FrameCryptor>,
    /// 상대 트랙의 풀기 (살려 두기만 한다)
    receiver_cryptors: Vec<FrameCryptor>,
    /// 화면 공유 트랙의 암호화 (`sender_cryptors` 안의 번호)
    video_sender_cryptor: Option<usize>,
    /// 상대 화면 트랙의 풀기 (`receiver_cryptors` 안의 번호)와 그 받는 쪽
    video_receiver: Option<(usize, libwebrtc::rtp_receiver::RtpReceiver)>,
    /// 내 화면 공유 트랙 (포워딩을 멈추면 되돌린다)
    screen_track: Option<libwebrtc::video_track::RtcVideoTrack>,
    /// 포워딩: 이 친구 화면의 풀기 앞에 끼운 탭 (한 번 끼우면 둔다)
    tap: Option<libwebrtc::native::encoded_tap::EncodedTap>,
    /// 포워딩(공유하는 사람 쪽): 이 시청자에게는 포워더가 대신 보내서 직접 보내기를 멈춤
    direct_paused: bool,
    /// 협상한 첫 코덱의 페이로드 번호. 한 번 다른 코덱으로 보내면 libwebrtc가 그 코덱을 목록 맨 앞에
    /// 두고 "정하지 않음"으로는 돌아가지 않아서, 되돌릴 코덱을 기억해 둔다.
    first_codec: Option<u8>,
    /// 상대가 화면 공유 코덱을 직접 골랐는지 (그러면 나도 그 코덱으로 보낸다)
    codec_by_hand: bool,
    /// 포워딩(포워더 쪽): 이 시청자에게 받은 화면을 넘기는 중
    forwarding_to: bool,
    /// 포워딩(시청자 쪽): 이 친구(포워더)를 거쳐 받는 화면의 주인
    receiving_via: Option<PublicKey>,
    /// 바꿔 끼운 뒤의 옛 풀기. libwebrtc가 아직 쓸 수 있어 이 연결을 닫은 뒤에 버린다.
    retired_cryptors: Vec<FrameCryptor>,
    /// 상대가 보내는 채팅·제어 메시지 속도 제한
    inbox: Inbox,
}

/// 아직 친구가 아닌 사람이 보낸 시그널.
struct HeldSignals {
    since: Instant,
    bytes: usize,
    signals: Vec<(String, SignalBody)>,
}

struct Engine {
    /// IP 숨기기 (중계 후보만 보냄)
    hide_ip: bool,
    /// 미디어 종단 간 암호화 키
    keys: MediaKeys,
    /// 누가 들어오거나 나가서 새 키를 나눠 줘야 함
    rekey: bool,
    factory: PeerConnectionFactory,
    rtc_config: RtcConfiguration,
    audio: EngineAudio,
    me: PublicKey,
    signaling: SignalingClient,
    friends: Friends,
    /// 지금 방에 있는 피어들
    present: HashSet<PublicKey>,
    /// 방에 들어온 순서 (나 포함). 맨 앞이 방장.
    order: Vec<PublicKey>,
    /// 마지막으로 알린 방장
    announced_host: Option<PublicKey>,
    /// 이번 통화에서 다시 잇지 않을 키 (내보냈거나 차단함)
    banned: HashSet<PublicKey>,
    /// 엔진을 멈출 이유 (방장이 나를 내보냄)
    quit: Option<String>,
    /// 친구별 연결 (최대 7개)
    sessions: HashMap<PublicKey, Session>,
    /// 원격 SDP보다 먼저 온 ICE 후보 (친구별)
    pending: HashMap<PublicKey, VecDeque<PendingCandidate>>,
    /// 방에 있지만 아직 친구가 아닌 사람이 보낸 시그널 (해석하지 않고 들고만 있음)
    held: HashMap<PublicKey, HeldSignals>,
    /// 시그널링 서버와 끊겨서 이어진 연결만으로 통화하는 중. 그동안 접속은 스스로 다시 붙는다.
    server_lost: bool,
    /// 서버와도 끊기고 이어진 친구도 없게 된 시각
    stranded: Option<Instant>,
    /// 이때까지 [`WATCH_INTERVAL`]마다 의심스러운 연결을 본다. 그 뒤로는 업로드를 잴 때 함께 본다.
    watch_until: Option<Instant>,
    generation: u64,
    /// 다시 연결을 시도할 친구와 시각
    retry: HashMap<PublicKey, Instant>,
    /// 내 소리를 꺼 두었는지
    muted: bool,
    /// 내 화면 공유 (캡처와 영상 소스)
    share: Arc<LocalShare>,
    /// 내 카메라
    camera: Arc<camera::LocalCamera>,
    /// 상대들에게 알린 내 카메라 상태
    camera_on: bool,
    /// 친구 카메라를 내 화면에 그리는 크기 (알려 준 친구만)
    camera_view: HashMap<PublicKey, u32>,
    /// 카메라를 켠 친구
    remote_camera: HashSet<PublicKey>,
    /// 상대들에게 알린 내 공유 상태
    sharing: bool,
    /// 상대들에게 알린, 내 공유가 소리와 함께 가는지 (공유 중이 아니면 `None`)
    share_sound: Option<bool>,
    /// 내 공유 fps (보내는 최대 프레임 수)
    share_fps: u32,
    share_settings: ShareSettings,
    encoders: EncoderInfo,
    /// 이 컴퓨터의 CPU 스레드 수 (보는 사람 수에 맞춰 보낼 코덱을 고를 때 쓴다)
    threads: usize,
    /// 내 업로드 재기
    uplink: UplinkMeter,
    /// 마지막으로 알린 내 업로드와 시각
    announced_uplink: Option<(Uplink, Instant)>,
    /// 친구들이 알려 준 업로드
    peer_uplinks: HashMap<PublicKey, Uplink>,
    /// 친구들이 알려 준 "TURN으로만 이어진 참가자"
    peer_turn: HashMap<PublicKey, Vec<PublicKey>>,
    /// 마지막으로 알린 내 "TURN으로만 이어진 참가자"
    announced_turn: Vec<PublicKey>,
    /// 내 화면 공유 크기 (TURN으로 보낼 때 720p로 줄이는 데 쓴다)
    share_size: Option<(u32, u32)>,
    /// 누가 공유할 차례인지 (공유한다고 알린 사람 모두를 안다)
    turn: ShareTurn<PublicKey>,
    /// 차례를 가져서 화면에 보여 주는 친구
    shown_sharer: Option<PublicKey>,
    /// 이번 캡처를 macOS 고르기 화면에서 고르는지. 첫 화면을 찍어야 공유다.
    picking: bool,
    /// 이번 캡처는 끝났다. 캡처가 끝나기 전에 남긴 알림이 늦게 와도 따르지 않는다.
    share_over: bool,
    /// 친구가 알려 준, 그 친구의 공유가 소리와 함께 오는지
    remote_share_sound: HashMap<PublicKey, bool>,
    /// 받은 공유 소리를 나에게 들려줄 크기
    share_volume: f32,
    /// 내가 공유할 때 포워딩 계획
    planner: Planner<PublicKey>,
    /// 공유를 시작한 시각
    share_started: Option<Instant>,
    /// 공유 중인 친구가 보낸 포워딩 계획 (번호)
    remote_plans: HashMap<PublicKey, u64>,
    /// 내가 포워더로 넘기는 중인 화면
    forward: Option<forward::Forwarding>,
    /// 탭과 같이 보는 포워딩 상태
    forward_sink: Arc<forward::ForwardSink>,
    /// 포워더의 부탁으로 마지막에 키프레임을 만든 시각
    last_keyframe: Option<Instant>,
    /// 업로드를 재 달라고 부탁한 후보와 시각 (한 번에 한 명)
    probing: Option<(PublicKey, Instant)>,
    /// 이번 공유에서 이미 재 본 후보
    probed: HashSet<PublicKey>,
    /// 내가 마지막으로 업로드를 재 준 상대와 시각
    last_probe: Option<(PublicKey, Instant)>,
    /// 화면을 보내는 연결이 대역폭 때문에 화질을 낮추기 시작한 시각
    limited_since: Option<Instant>,
    /// 공유 시작 때 건 비트레이트 바닥을 풀 때
    start_floor: crate::quality::StartFloor,
    /// 업로드가 모자라서 포워딩 중 (이번 공유 동안 이어 간다)
    capacity_forward: bool,
    /// 다 쓴 암호화 객체와 넘기던 트랙. libwebrtc가 아직 쓸 수 있어 통화가 끝날 때 버린다.
    retired: Vec<Box<dyn std::any::Any + Send>>,
    /// 통화를 끝내는 중
    closing: bool,
    /// 시험음 모드에서 소리를 계속 넣는 태스크
    tone_task: Option<JoinHandle<()>>,
    pc_tx: mpsc::UnboundedSender<(u64, PcEvent)>,
    events: mpsc::UnboundedSender<CallEvent>,
    /// 시험에서 본다: 채널이 열려 있지 않아도 누구에게 무엇을 보내려 했는지
    /// 해상도 단계용: 지난번에 읽은 캡처 숫자
    last_capture: Option<(Instant, CaptureSnapshot)>,
    #[cfg(test)]
    control_log: std::sync::Mutex<Vec<(PublicKey, ControlMessage)>>,
    /// 프레임 제한을 새로 시작하게 한 연결 (시험용)
    #[cfg(test)]
    adaptation_resets: std::sync::Mutex<Vec<PublicKey>>,
    /// 카메라를 시작하며 정한 비트레이트 (시험용)
    #[cfg(test)]
    camera_starts: std::sync::Mutex<Vec<(PublicKey, u64)>>,
}

/// 엔진이 쓰는 것 중 바깥에서 만들어 넘기는 것.
struct EngineParts {
    factory: PeerConnectionFactory,
    audio: EngineAudio,
    signaling: SignalingClient,
    share: Arc<LocalShare>,
    camera: Arc<camera::LocalCamera>,
    encoders: EncoderInfo,
    tone_task: Option<JoinHandle<()>>,
    pc_tx: mpsc::UnboundedSender<(u64, PcEvent)>,
    events: mpsc::UnboundedSender<CallEvent>,
}

fn rtc_config(config: &CallConfig) -> RtcConfiguration {
    let mut rtc_config = RtcConfiguration::default();
    rtc_config.ice_servers = config
        .ice_servers
        .iter()
        .map(|s| IceServer {
            urls: s.urls.clone(),
            username: s.username.clone(),
            password: s.password.clone(),
        })
        .collect();
    if config.hide_ip {
        // 내 기기는 TURN 중계 후보만 모은다. 친구에게 내 공인·사설 IP가 담긴 후보가 가지 않는다.
        rtc_config.ice_transport_type = IceTransportsType::Relay;
    }
    rtc_config
}

impl Engine {
    fn new(
        identity: &Identity,
        friends: Friends,
        config: &CallConfig,
        parts: EngineParts,
    ) -> Result<Self> {
        Ok(Self {
            hide_ip: config.hide_ip,
            keys: MediaKeys::new(identity.public_key().to_string())?,
            rekey: false,
            factory: parts.factory,
            rtc_config: rtc_config(config),
            audio: parts.audio,
            me: identity.public_key(),
            signaling: parts.signaling,
            friends,
            present: HashSet::new(),
            order: Vec::new(),
            announced_host: None,
            banned: HashSet::new(),
            quit: None,
            sessions: HashMap::new(),
            pending: HashMap::new(),
            held: HashMap::new(),
            server_lost: false,
            stranded: None,
            watch_until: None,
            generation: 0,
            retry: HashMap::new(),
            muted: false,
            share: parts.share,
            camera: parts.camera,
            camera_on: false,
            camera_view: HashMap::new(),
            remote_camera: HashSet::new(),
            sharing: false,
            share_fps: crate::capture::DEFAULT_FPS,
            share_settings: config.share.clone(),
            encoders: parts.encoders,
            threads: std::thread::available_parallelism().map_or(1, |n| n.get()),
            uplink: UplinkMeter::new(config.share.upload_bps),
            announced_uplink: None,
            peer_uplinks: HashMap::new(),
            peer_turn: HashMap::new(),
            announced_turn: Vec::new(),
            share_size: None,
            turn: ShareTurn::new(identity.public_key()),
            shown_sharer: None,
            picking: false,
            share_over: false,
            share_sound: None,
            remote_share_sound: HashMap::new(),
            share_volume: 1.0,
            planner: Planner::new(),
            share_started: None,
            remote_plans: HashMap::new(),
            forward: None,
            forward_sink: Arc::new(forward::ForwardSink::default()),
            last_keyframe: None,
            probing: None,
            probed: HashSet::new(),
            last_probe: None,
            limited_since: None,
            start_floor: Default::default(),
            capacity_forward: false,
            retired: Vec::new(),
            closing: false,
            last_capture: None,
            #[cfg(test)]
            control_log: Default::default(),
            #[cfg(test)]
            adaptation_resets: Default::default(),
            #[cfg(test)]
            camera_starts: Default::default(),
            tone_task: parts.tone_task,
            pc_tx: parts.pc_tx,
            events: parts.events,
        })
    }

    async fn run(
        mut self,
        peers: Vec<PublicKey>,
        mut signals: mpsc::UnboundedReceiver<SignalingEvent>,
        mut commands: mpsc::UnboundedReceiver<Command>,
        mut pc_events: mpsc::UnboundedReceiver<(u64, PcEvent)>,
    ) {
        self.emit(CallEvent::Joined {
            others_in_room: peers.len(),
        });
        // 서버는 먼저 들어온 사람부터 알려 준다. 나는 맨 뒤.
        self.order = peers.clone();
        self.order.push(self.me);
        self.announce_host();
        for peer in peers {
            self.on_peer_present(peer).await;
        }
        if !self.present.iter().any(|p| self.friends.contains(p)) {
            self.emit(CallEvent::WaitingForFriend);
        }

        let mut uplink_tick = tokio::time::interval(UPLINK_INTERVAL);
        uplink_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut link_tick = tokio::time::interval(SHARE_LINK_INTERVAL);
        link_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut watch_tick = tokio::time::interval(WATCH_INTERVAL);
        watch_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            self.quit_if_stranded(Instant::now());
            if let Some(reason) = self.quit.take() {
                self.teardown_all();
                self.emit(CallEvent::Stopped { reason });
                break;
            }
            self.process_keys();
            let next_timeout = self
                .sessions
                .values()
                .filter(|s| !s.connected)
                .map(|s| s.started + CONNECT_TIMEOUT)
                .min();
            let next_retry = self
                .retry
                .values()
                .copied()
                .chain(next_timeout)
                .chain(self.keys.due())
                .chain(self.stranded.map(|at| at + STRANDED_FOR))
                .min();
            let retry_sleep: Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
                match next_retry {
                    Some(at) => Box::pin(tokio::time::sleep_until(at.into())),
                    None => Box::pin(std::future::pending()),
                };
            tokio::select! {
                Some(ev) = signals.recv() => self.on_signaling(ev).await,
                cmd = commands.recv() => {
                    match cmd {
                        Some(Command::SendText(text)) => self.send_text(&text),
                        Some(Command::SetMuted(muted)) => self.set_muted(muted),
                        Some(Command::SetShareVolume(volume)) => self.set_share_volume(volume),
                        Some(Command::ShareOpening { picking }) => self.on_share_opening(picking),
                        Some(Command::ShareChanged { sharing: true, fps, .. }) => {
                            self.on_share_opened(fps)
                        }
                        Some(Command::ShareChanged { sharing: false, reason, .. }) => {
                            self.on_share_ended(reason)
                        }
                        Some(Command::CameraOn) => self.on_camera_on(),
                        Some(Command::CameraOff) => self.on_camera_off(None),
                        Some(Command::CameraFailed(number, problem)) => {
                            self.on_camera_failed(number, problem)
                        }
                        Some(Command::CameraView(peer, height)) => {
                            self.on_camera_view(peer, height)
                        }
                        Some(Command::Stats(reply)) => {
                            let stats = self.read_stats().await;
                            let _ = reply.send(stats);
                        }
                        Some(Command::Uplinks(reply)) => {
                            let _ = reply.send(self.uplinks());
                        }
                        Some(Command::Capture(ev)) => self.on_capture_event(ev),
                        Some(Command::ShareAudioProblem(reason)) => {
                            self.on_share_audio_problem(reason)
                        }
                        Some(Command::Kick(peer)) => self.kick(peer).await,
                        Some(Command::Block(peer)) => self.block(peer),
                        Some(Command::AddFriend(friend)) => self.add_friend(friend).await,
                        Some(Command::HangUp) | None => {
                            let peers: Vec<PublicKey> = self.sessions.keys().copied().collect();
                            for peer in &peers {
                                self.send_control(peer, &ControlMessage::Bye);
                                let _ = self.signaling.send(*peer, SignalBody::Bye);
                            }
                            if !peers.is_empty() {
                                // Bye가 서버로 나갈 시간을 잠깐 준다.
                                tokio::time::sleep(Duration::from_millis(100)).await;
                            }
                            self.teardown_all();
                            break;
                        }
                    }
                }
                Some((generation, ev)) = pc_events.recv() => {
                    let peer = self
                        .sessions
                        .values()
                        .find(|s| s.generation == generation)
                        .map(|s| s.peer);
                    if let Some(peer) = peer {
                        self.on_pc_event(peer, ev).await;
                    }
                }
                _ = uplink_tick.tick() => self.measure_uplink().await,
                _ = link_tick.tick(), if self.sharing => self.check_share_links().await,
                _ = watch_tick.tick(), if self.watch_until.is_some() => self.watch_links().await,
                _ = retry_sleep => {
                    let now = Instant::now();
                    self.expire_stuck(now);
                    let due: Vec<PublicKey> = self
                        .retry
                        .iter()
                        .filter(|(_, at)| **at <= now)
                        .map(|(p, _)| *p)
                        .collect();
                    for peer in due {
                        self.retry.remove(&peer);
                        if !self.sessions.contains_key(&peer) && self.present.contains(&peer) {
                            self.connect_to(peer).await;
                        }
                    }
                }
            }
        }
        if let Some(t) = self.tone_task.take() {
            t.abort();
        }
        if self.audio.uses_platform_adm() {
            self.factory.release_platform_adm();
        }
    }

    fn emit(&self, event: CallEvent) {
        let _ = self.events.send(event);
    }

    fn name(&self, key: &PublicKey) -> String {
        self.friends.display_name(key)
    }

    /// 나면 "나", 아니면 친구 이름.
    fn who(&self, key: &PublicKey) -> String {
        if *key == self.me {
            "나".into()
        } else {
            self.name(key)
        }
    }

    /// 내가 제안(offer)을 보내는 쪽인지. 공개키가 작은 쪽이 보낸다.
    fn i_offer_to(&self, peer: &PublicKey) -> bool {
        self.me < *peer
    }

    /// 방에 연결된(또는 연결 중인) 친구가 아무도 없으면 기다린다고 알린다.
    fn maybe_waiting(&self) {
        if self.sessions.is_empty() {
            self.emit(CallEvent::WaitingForFriend);
        }
    }

    async fn on_peer_present(&mut self, peer: PublicKey) {
        if peer == self.me {
            return;
        }
        self.present.insert(peer);
        if self.banned.contains(&peer) || self.friends.is_blocked(&peer) {
            log::debug!("내보냈거나 차단한 {} 는 잇지 않음", peer.short());
            return;
        }
        if !self.friends.contains(&peer) {
            self.emit(CallEvent::StrangerIgnored { key: peer });
            return;
        }
        if self.sessions.contains_key(&peer) {
            return;
        }
        if self.sessions.len() + 1 >= crate::MAX_PARTICIPANTS {
            self.emit(CallEvent::Warning(format!(
                "{} 님이 들어왔지만 이미 최대 {}명이라 연결하지 않음",
                self.name(&peer),
                crate::MAX_PARTICIPANTS
            )));
            return;
        }
        self.emit(CallEvent::Connecting {
            name: self.name(&peer),
        });
        if self.i_offer_to(&peer) {
            self.connect_to(peer).await;
        }
        // 아니면 상대의 제안을 기다린다.
    }

    /// 이미 이어졌거나 잇는 중인 친구가 서버에 다시 붙음.
    async fn on_peer_back(&mut self, peer: PublicKey) {
        let now = Instant::now();
        let Some(s) = self.sessions.get_mut(&peer) else {
            return;
        };
        if s.connected {
            // 상대는 우리와의 연결을 이미 버렸을 수 있다.
            s.away = false;
            s.doubt = Some(now);
            self.watch(now);
        } else if s.offerer {
            // 상대가 끊겨 있는 동안 보낸 제안은 사라졌다.
            self.reconnect(peer, "상대가 서버에 다시 붙음").await;
        }
    }

    /// 지금 방장 (방에 가장 먼저 들어온 사람).
    fn host(&self) -> Option<PublicKey> {
        self.order.first().copied()
    }

    /// 방장이 바뀌었으면 알린다.
    fn announce_host(&mut self) {
        let host = self.host();
        if host == self.announced_host {
            return;
        }
        self.announced_host = host;
        if let Some(h) = host {
            let me = h == self.me;
            self.emit(CallEvent::Host {
                name: if me { "나".to_owned() } else { self.name(&h) },
                me,
            });
        }
    }

    /// 내가 방장이면 친구를 내보낸다.
    async fn kick(&mut self, peer: PublicKey) {
        if self.host() != Some(self.me) {
            let host = self.host().map(|h| self.name(&h)).unwrap_or_default();
            self.emit(CallEvent::Warning(format!(
                "방장만 내보낼 수 있어요 (지금 방장: {host})"
            )));
            return;
        }
        if peer == self.me {
            return;
        }
        let msg = ControlMessage::Kick {
            key: peer.to_string(),
        };
        let others: Vec<PublicKey> = self.sessions.keys().copied().collect();
        for p in &others {
            self.send_control(p, &msg);
        }
        // 내보내는 친구에게도 알림이 나갈 시간을 잠깐 준다.
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.remove_banned(peer);
        self.emit(CallEvent::PeerKicked {
            name: self.name(&peer),
            by: "나".to_owned(),
        });
    }

    /// 친구를 차단한다 (이번 통화).
    fn block(&mut self, peer: PublicKey) {
        if peer == self.me {
            return;
        }
        self.remove_banned(peer);
        self.emit(CallEvent::PeerBlocked {
            name: self.name(&peer),
        });
    }

    /// 통화 중에 친구가 된 사람. 이미 방에 있으면 연결하고, 그 사람이 먼저 보낸 제안이 있으면 이어 쓴다.
    async fn add_friend(&mut self, friend: Friend) {
        let peer = friend.key;
        if peer == self.me || self.friends.is_blocked(&peer) {
            return;
        }
        if !self.friends.contains(&peer) {
            self.friends.friends.push(friend);
        }
        if !self.present.contains(&peer) || self.sessions.contains_key(&peer) {
            return;
        }
        self.on_peer_present(peer).await;
        let held = self.held.remove(&peer);
        for (session, body) in held
            .filter(|h| h.since.elapsed() < HELD_FOR)
            .into_iter()
            .flat_map(|h| h.signals)
        {
            self.on_friend_signal(peer, session, body).await;
        }
    }

    /// 아직 친구가 아닌 사람의 시그널을 잠깐 들고 있는다. 내용은 해석하지 않는다.
    fn hold_signal(&mut self, from: PublicKey, session: String, body: SignalBody) {
        if !self.present.contains(&from) {
            return;
        }
        let size = match &body {
            SignalBody::Offer { sdp, .. } | SignalBody::Answer { sdp } => sdp.len(),
            SignalBody::Candidate { candidate, .. } => candidate.len(),
            SignalBody::Bye => {
                self.held.remove(&from);
                return;
            }
        };
        if matches!(body, SignalBody::Offer { .. }) {
            // 새 제안이 오면 앞의 것은 쓸모없다.
            self.held.insert(
                from,
                HeldSignals {
                    since: Instant::now(),
                    bytes: 0,
                    signals: vec![],
                },
            );
        }
        let Some(h) = self.held.get_mut(&from) else {
            return;
        };
        if h.signals.len() < MAX_HELD_SIGNALS && h.bytes + size <= MAX_HELD_BYTES {
            h.bytes += size;
            h.signals.push((session, body));
        }
    }

    /// 시그널링 서버와 끊김. 이어진 친구와는 그 연결로 통화를 계속하고, 접속은 스스로 다시 붙는다 (#236).
    fn on_server_lost(&mut self, reason: String) {
        log::warn!("시그널링 서버와 끊김: {reason}");
        self.server_lost = true;
        self.held.clear();
        self.retry.clear();
        // 아직 붙지 않은 연결은 서버 없이는 붙을 수 없다. 서버에 다시 붙으면 새로 시작한다.
        let unfinished: Vec<PublicKey> = self
            .sessions
            .values()
            .filter(|s| !s.connected)
            .map(|s| s.peer)
            .collect();
        for peer in unfinished {
            self.teardown(&peer);
            self.pending.remove(&peer);
            self.emit(CallEvent::ConnectionLost {
                name: self.name(&peer),
                reason: "서버와 끊김".into(),
            });
        }
        self.emit(CallEvent::ServerLost);
    }

    /// 방에 다시 들어감. `peers`는 지금 방에 있는 사람들이다.
    async fn on_server_back(&mut self, peers: Vec<PublicKey>) {
        self.server_lost = false;
        self.emit(CallEvent::ServerBack);
        let now = Instant::now();
        let here: HashSet<PublicKey> = peers.iter().copied().collect();
        let known = std::mem::take(&mut self.present);
        for s in self.sessions.values_mut() {
            // 서버가 다시 켜졌으면 아직 안 돌아온 사람이 있다. 이어진 통화는 그대로 둔다.
            s.away = !here.contains(&s.peer);
            s.doubt = Some(now);
        }
        self.watch(now);
        // 서버가 기억하는 차례는 서버가 다시 켜지면 사라진다. 아는 차례를 지키고 처음 보는 사람만 뒤에 붙인다.
        let (me, sessions) = (self.me, &self.sessions);
        self.order
            .retain(|p| *p == me || here.contains(p) || sessions.contains_key(p));
        for peer in &peers {
            if !self.order.contains(peer) {
                self.order.push(*peer);
            }
        }
        self.announce_host();
        for peer in peers {
            if known.contains(&peer) && !self.friends.contains(&peer) {
                self.present.insert(peer); // 모르는 사람이라고 이미 알렸다
            } else {
                self.on_peer_present(peer).await;
            }
        }
        if !self.present.iter().any(|p| self.friends.contains(p)) {
            self.maybe_waiting();
        }
    }

    /// 서버와도 끊기고 이어진 친구도 없는 채로 오래 지났으면 통화를 끝낸다.
    fn quit_if_stranded(&mut self, now: Instant) {
        if !self.server_lost || !self.sessions.is_empty() {
            self.stranded = None;
            return;
        }
        let since = *self.stranded.get_or_insert(now);
        if self.quit.is_none() && now >= since + STRANDED_FOR {
            self.quit = Some("친구들과 연결이 끊겼고, 서버에도 다시 붙지 못했어요".into());
        }
    }

    /// 나갔다고 서버가 알려 줄 수 없는 사람을 방에서 직접 뺀다.
    fn forget_if_server_lost(&mut self, peer: &PublicKey) {
        if self.server_lost || self.sessions.get(peer).is_some_and(|s| s.away) {
            self.present.remove(peer);
            self.order.retain(|p| p != peer);
            self.announce_host();
        }
    }

    /// 지금부터 얼마 동안 의심스러운 연결을 촘촘히 본다.
    fn watch(&mut self, now: Instant) {
        self.watch_until = Some(now + WATCH_FOR);
    }

    /// 의심스러운 연결의 패킷 수를 읽고 살아 있는지 정한다.
    async fn watch_links(&mut self) {
        let doubtful: Vec<(PublicKey, PeerConnection)> = self
            .sessions
            .values()
            .filter(|s| s.connected && (s.away || s.doubt.is_some()))
            .map(|s| (s.peer, s.pc.clone()))
            .collect();
        for (peer, pc) in &doubtful {
            let Ok(raw) = pc.get_stats().await else {
                continue;
            };
            if let Some(s) = self.sessions.get_mut(peer) {
                s.pulse.read(Instant::now(), heard(&raw));
            }
        }
        let now = Instant::now();
        if doubtful.is_empty() || self.watch_until.is_some_and(|until| now >= until) {
            self.watch_until = None;
        }
        self.judge_links(now).await;
    }

    /// 조용해진 연결을 정리한다. 방에 있는 친구면 새로 잇는다.
    async fn judge_links(&mut self, now: Instant) {
        let mut gone = Vec::new();
        let mut broken = Vec::new();
        for s in self.sessions.values_mut().filter(|s| s.connected) {
            if s.away {
                if s.pulse.stopped(now, Duration::ZERO) {
                    gone.push(s.peer);
                }
            } else if let Some(since) = s.doubt {
                if s.pulse.stopped(now, PRESENT_PATIENCE) {
                    s.doubt = None;
                    broken.push(s.peer);
                } else if now >= since + WATCH_FOR {
                    s.doubt = None;
                }
            }
        }
        for peer in gone {
            log::info!("서버와 끊긴 {} 에게서 패킷도 오지 않음", peer.short());
            self.forget_if_server_lost(&peer);
            self.teardown(&peer);
            self.emit(CallEvent::PeerLeft {
                name: self.name(&peer),
            });
            self.maybe_waiting();
        }
        for peer in broken {
            // 응답하는 쪽은 상대가 새로 제안하기를 기다린다. 그동안 연결이 돌아올 수도 있다.
            if self.present.contains(&peer) && self.i_offer_to(&peer) {
                self.reconnect(peer, "상대 쪽 연결이 끝남").await;
            }
        }
    }

    /// 연결을 버리고 새로 제안한다.
    async fn reconnect(&mut self, peer: PublicKey, reason: &str) {
        log::info!("{} 와 새로 이음: {reason}", peer.short());
        self.teardown(&peer);
        self.pending.remove(&peer);
        self.emit(CallEvent::ConnectionLost {
            name: self.name(&peer),
            reason: reason.into(),
        });
        self.connect_to(peer).await;
    }

    /// 친구가 통화를 끊음.
    fn on_bye(&mut self, from: PublicKey) {
        self.forget_if_server_lost(&from);
        if self.sessions.contains_key(&from) {
            self.teardown(&from);
            self.emit(CallEvent::PeerLeft {
                name: self.name(&from),
            });
            self.maybe_waiting();
        }
        if self.server_lost
            && self.sessions.is_empty()
            && !self.present.iter().any(|p| self.friends.contains(p))
        {
            // 모두 스스로 나갔으니 기다릴 사람이 없다.
            self.quit = Some("친구들과 연결이 끝났고, 서버도 꺼져 있어요".into());
        }
    }

    /// 다시 잇지 않을 키로 정하고 연결을 끊는다.
    fn remove_banned(&mut self, peer: PublicKey) {
        self.banned.insert(peer);
        self.retry.remove(&peer);
        self.pending.remove(&peer);
        if self.sessions.contains_key(&peer) {
            self.teardown(&peer);
            self.maybe_waiting();
        }
    }

    /// 친구가 보낸 내보내기. 방장이 보낸 것만 따른다.
    fn on_kick(&mut self, from: PublicKey, key: &str) {
        if self.host() != Some(from) {
            log::warn!("방장이 아닌 {} 의 내보내기를 무시함", from.short());
            return;
        }
        let by = self.name(&from);
        if key == self.me.to_string() {
            self.quit = Some(format!("방장({by} 님)이 나를 방에서 내보냈어요"));
            return;
        }
        // 내보내진 사람이 먼저 끊겨 서버의 "나감" 알림이 먼저 왔을 수 있다.
        // 그래도 내보냄을 알리고, 이번 통화에서는 다시 잇지 않는다.
        let Ok(target) = key.parse::<PublicKey>() else {
            log::warn!("내보내기 키 형식이 틀림");
            return;
        };
        if target == self.me || self.banned.contains(&target) {
            return;
        }
        self.remove_banned(target);
        self.emit(CallEvent::PeerKicked {
            name: self.name(&target),
            by,
        });
    }

    /// 친구가 보낸 채팅·제어 메시지를 받아도 되는지 (너무 잦으면 버린다).
    fn allow_message(&mut self, peer: &PublicKey) -> bool {
        let Some(s) = self.sessions.get_mut(peer) else {
            return false;
        };
        if s.inbox.allow(Instant::now()) {
            return true;
        }
        if s.inbox.dropped == Inbox::WARN_AFTER {
            let name = self.name(peer);
            self.emit(CallEvent::Warning(format!(
                "{name} 님이 메시지를 너무 많이 보내 일부를 버리고 있어요"
            )));
        }
        false
    }

    /// 새 키를 나눠 주고, 바꿀 때가 된 키로 바꾼다.
    fn process_keys(&mut self) {
        let now = Instant::now();
        if std::mem::take(&mut self.rekey) && !self.sessions.is_empty() {
            match self.keys.rotate(now) {
                Ok((index, key)) => {
                    log::debug!(
                        "미디어 키를 {index}번으로 바꿀 준비 (참가자 {}명)",
                        self.sessions.len()
                    );
                    let peers: Vec<PublicKey> = self.sessions.keys().copied().collect();
                    for peer in peers {
                        self.send_key(&peer, index, &key);
                    }
                }
                Err(e) => log::warn!("새 미디어 키를 만들지 못함: {e:#}"),
            }
        }
        if let Some(index) = self.keys.take_due(now) {
            log::debug!("미디어 키를 {index}번으로 바꿈");
            for s in self.sessions.values() {
                for fc in &s.sender_cryptors {
                    fc.set_key_index(index);
                }
            }
        }
    }

    fn send_key(&self, peer: &PublicKey, index: i32, key: &[u8]) {
        let Ok(index) = u8::try_from(index) else {
            return;
        };
        self.send_control(
            peer,
            &ControlMessage::Key {
                index,
                key: encode_hex(key),
            },
        );
    }

    /// 연결의 모든 송수신 트랙에 프레임 암호화를 붙인다 (한 번만).
    ///
    /// 제안이나 응답을 내보내기 전에 부른다. 상대가 그것을 받아야 연결이 이어지므로, 첫 프레임이 오갈 때는
    /// 늘 붙어 있다. 응답을 넣은 뒤에 붙이면 그 사이 연결이 먼저 이어질 수 있다. 그러면 상대의 암호화된
    /// 첫 화면이 디코더로 바로 들어가 화면이 깨지고 3초쯤 멈춘다 (#156).
    fn attach_cryptors(&mut self, peer: &PublicKey) {
        let Some(s) = self.sessions.get(peer) else {
            return;
        };
        if !s.sender_cryptors.is_empty() || !s.receiver_cryptors.is_empty() {
            return;
        }
        let peer_id = peer.to_string();
        let mut senders = Vec::new();
        let mut receivers = Vec::new();
        let mut video_sender = None;
        let mut video_receiver = None;
        let mut camera_mid = None;
        for t in s.pc.transceivers() {
            if let Some(track) = t.sender().track() {
                if track.id() == SCREEN_TRACK {
                    video_sender = Some(senders.len());
                }
                if track.id() == CAMERA_TRACK {
                    camera_mid = t.mid();
                }
                senders.push(self.keys.sender_cryptor(&self.factory, t.sender()));
            }
            let receiver = t.receiver();
            // 첫 영상 자리가 화면이고, 그다음이 카메라다.
            if video_receiver.is_none()
                && matches!(receiver.track(), Some(MediaStreamTrack::Video(_)))
            {
                video_receiver = Some((receivers.len(), receiver.clone()));
            }
            receivers.push(
                self.keys
                    .receiver_cryptor(&self.factory, &peer_id, receiver),
            );
        }
        if let Some(s) = self.sessions.get_mut(peer) {
            s.sender_cryptors = senders;
            s.receiver_cryptors = receivers;
            s.video_sender_cryptor = video_sender;
            s.video_receiver = video_receiver;
            s.camera_mid = camera_mid;
        }
    }

    /// 오래 "연결하는 중"인 연결을 정리한다. 제안하는 쪽이면 다시 시도한다.
    fn expire_stuck(&mut self, now: Instant) {
        let stuck: Vec<PublicKey> = self
            .sessions
            .values()
            .filter(|s| !s.connected && now >= s.started + CONNECT_TIMEOUT)
            .map(|s| s.peer)
            .collect();
        for peer in stuck {
            log::warn!(
                "{} 연결이 {CONNECT_TIMEOUT:?} 안에 붙지 않아 다시 시작함",
                peer.short()
            );
            self.teardown(&peer);
            self.pending.remove(&peer);
            if self.present.contains(&peer) && self.i_offer_to(&peer) {
                self.retry.insert(peer, now);
            }
        }
    }

    async fn connect_to(&mut self, peer: PublicKey) {
        // 서버와 끊겼으면 제안을 보낼 길이 없다. 다시 붙었을 때 새로 잇는다.
        if self.banned.contains(&peer) || self.server_lost {
            return;
        }
        if let Err(e) = self.start_offer(peer).await {
            self.teardown(&peer);
            self.emit(CallEvent::Warning(format!(
                "{} 님과 연결 시작 실패: {e:#}",
                self.name(&peer)
            )));
            self.retry.insert(peer, Instant::now() + RETRY_DELAY);
        }
    }

    async fn on_signaling(&mut self, ev: SignalingEvent) {
        match ev {
            SignalingEvent::PeerJoined(peer) => {
                if !self.order.contains(&peer) {
                    self.order.push(peer);
                }
                self.announce_host();
                self.on_peer_back(peer).await;
                self.on_peer_present(peer).await
            }
            // 서버와만 끊긴 것일 수 있다. 연결이 살아 있으면 통화를 이어 간다 (#236).
            SignalingEvent::PeerLeft { peer, lost: true }
                if self.sessions.get(&peer).is_some_and(|s| s.connected) =>
            {
                self.present.remove(&peer);
                if let Some(s) = self.sessions.get_mut(&peer) {
                    s.away = true;
                }
                self.watch(Instant::now());
                // 앱이 꺼진 것이면 이 친구를 거쳐 보던 사람들의 화면이 멈춰 있다.
                self.replan();
            }
            SignalingEvent::PeerLeft { peer, .. } => {
                self.order.retain(|p| *p != peer);
                self.announce_host();
                self.present.remove(&peer);
                self.retry.remove(&peer);
                self.pending.remove(&peer);
                self.held.remove(&peer);
                if self.sessions.contains_key(&peer) {
                    self.teardown(&peer);
                    self.emit(CallEvent::PeerLeft {
                        name: self.name(&peer),
                    });
                    self.maybe_waiting();
                }
            }
            SignalingEvent::Signal {
                from,
                session,
                body,
            } => {
                if self.banned.contains(&from) || self.friends.is_blocked(&from) {
                    log::warn!("내보냈거나 차단한 {} 의 시그널을 무시함", from.short());
                    return;
                }
                if !self.friends.contains(&from) {
                    log::debug!("아직 친구가 아닌 {} 의 시그널은 쓰지 않음", from.short());
                    self.hold_signal(from, session, body);
                    return;
                }
                self.on_friend_signal(from, session, body).await;
            }
            SignalingEvent::ServerError { code, message } => {
                log::debug!("서버 오류 {code:?}: {message}");
            }
            SignalingEvent::Retrying(reason) => self.on_server_lost(reason),
            SignalingEvent::Rejoined(peers) => self.on_server_back(peers).await,
            SignalingEvent::Disconnected(reason) => self.quit = Some(reason),
        }
    }

    async fn on_friend_signal(&mut self, from: PublicKey, session: String, body: SignalBody) {
        if let Err(e) = self.on_signal(from, session, body).await {
            self.emit(CallEvent::Warning(format!(
                "{} 님과 연결 정보 교환 실패: {e:#}",
                self.name(&from)
            )));
        }
    }

    async fn on_signal(
        &mut self,
        from: PublicKey,
        session: String,
        body: SignalBody,
    ) -> Result<()> {
        match body {
            SignalBody::Offer { sdp, prefer } => {
                if self.i_offer_to(&from) {
                    bail!("내가 제안하는 쪽인데 상대가 제안을 보냄 (버전이 다를 수 있음)");
                }
                if self.sessions.contains_key(&from) {
                    // 같은 친구의 새 제안: 상대가 다시 시작했거나 재연결하는 것이므로 새로 만든다.
                    self.teardown(&from);
                    self.emit(CallEvent::Connecting {
                        name: self.name(&from),
                    });
                } else if self.sessions.len() + 1 >= crate::MAX_PARTICIPANTS {
                    bail!("이미 최대 {}명과 통화 중", crate::MAX_PARTICIPANTS);
                }
                self.retry.remove(&from);
                let pc = self.new_session(from, false)?;
                // 응답하는 쪽은 상대 제안에 적힌 순서로 보낸다. 내가 화면 공유 코덱을 직접 골랐으면
                // 제안에서 그 코덱을 맨 앞으로 옮겨 그 코덱으로 보내게 한다 (내 쪽에서만 바꾸는 사본).
                let offered = crate::quality::sdp_video_codecs(&sdp);
                let with_camera = camera::offers_camera(&sdp);
                let sdp = match self.share_settings.codec.sdp_name() {
                    Some(mine) => crate::quality::move_video_codec_first(&sdp, mine),
                    None => sdp,
                };
                let offer = SessionDescription::parse(&sdp, SdpType::Offer)
                    .map_err(|e| anyhow!("제안 SDP 해석 실패: {e:?}"))?;
                pc.set_remote_description(offer)
                    .await
                    .map_err(|e| anyhow!("원격 SDP 설정 실패: {e:?}"))?;
                self.set_remote_session(&from, &session);
                self.add_audio_track(&from, &pc)?;
                self.add_screen_track(&from, &pc, Some((prefer.as_deref(), &offered)))?;
                self.add_share_audio_track(&from, &pc)?;
                if with_camera {
                    self.add_camera_track(&from, &pc)?;
                }
                self.open_control_channel(&from, &pc)?;
                let answer = pc
                    .create_answer(Default::default())
                    .await
                    .map_err(|e| anyhow!("응답 만들기 실패: {e:?}"))?;
                pc.set_local_description(answer.clone())
                    .await
                    .map_err(|e| anyhow!("내 SDP 설정 실패: {e:?}"))?;
                self.remember_codec(&from, prefer.is_some());
                self.apply_video_params(&from);
                self.apply_share_audio_params(&from);
                self.apply_camera_params_all();
                self.attach_cryptors(&from);
                self.signaling.send(
                    from,
                    SignalBody::Answer {
                        sdp: answer.to_string(),
                    },
                )?;
                self.flush_pending(&from).await;
            }
            SignalBody::Answer { sdp } => {
                let Some(s) = self.sessions.get(&from) else {
                    return Ok(());
                };
                if !s.offerer || s.remote_session.is_some() {
                    return Ok(());
                }
                let pc = s.pc.clone();
                let answer = SessionDescription::parse(&sdp, SdpType::Answer)
                    .map_err(|e| anyhow!("응답 SDP 해석 실패: {e:?}"))?;
                pc.set_remote_description(answer)
                    .await
                    .map_err(|e| anyhow!("원격 SDP 설정 실패: {e:?}"))?;
                self.set_remote_session(&from, &session);
                self.remember_codec(&from, false);
                self.apply_video_params(&from);
                self.apply_share_audio_params(&from);
                self.apply_camera_params_all();
                self.flush_pending(&from).await;
            }
            SignalBody::Candidate {
                mid,
                mline_index,
                candidate,
            } => {
                let ready = self
                    .sessions
                    .get(&from)
                    .filter(|s| s.remote_session.as_deref() == Some(&session))
                    .map(|s| s.pc.clone());
                match ready {
                    Some(pc) => add_candidate(&pc, &mid, mline_index, &candidate).await,
                    None => {
                        let queue = self.pending.entry(from).or_default();
                        if queue.len() >= MAX_PENDING_CANDIDATES {
                            queue.pop_front();
                        }
                        queue.push_back(PendingCandidate {
                            session,
                            mid,
                            mline_index,
                            candidate,
                        });
                    }
                }
            }
            SignalBody::Bye => self.on_bye(from),
        }
        Ok(())
    }

    fn set_remote_session(&mut self, peer: &PublicKey, session: &str) {
        if let Some(s) = self.sessions.get_mut(peer) {
            s.remote_session = Some(session.to_owned());
        }
    }

    /// 원격 SDP를 받은 뒤, 미리 와 있던 같은 세션의 후보를 반영한다.
    async fn flush_pending(&mut self, peer: &PublicKey) {
        let Some(s) = self.sessions.get(peer) else {
            return;
        };
        let pc = s.pc.clone();
        let Some(session) = s.remote_session.clone() else {
            return;
        };
        let Some(queue) = self.pending.remove(peer) else {
            return;
        };
        for c in queue.into_iter().filter(|c| c.session == session) {
            add_candidate(&pc, &c.mid, c.mline_index, &c.candidate).await;
        }
    }

    /// 내 소리 트랙을 연결에 붙인다.
    ///
    /// 제안하는 쪽은 제안을 만들기 전에, 응답하는 쪽은 원격 제안을 넣은 뒤에 붙인다.
    /// 그래야 응답하는 쪽이 제안의 오디오 자리를 그대로 써서 주고받기(sendrecv)가 된다.
    fn add_audio_track(&mut self, peer: &PublicKey, pc: &PeerConnection) -> Result<()> {
        let track = match &self.audio {
            EngineAudio::Device => self.factory.create_device_audio_track("jojal-mic"),
            EngineAudio::Tone(source) | EngineAudio::Synthetic(source) => self
                .factory
                .create_audio_track("jojal-audio", source.clone()),
        };
        track.set_enabled(!self.muted);
        pc.add_track(MediaStreamTrack::Audio(track.clone()), &["jojal"])
            .map_err(|e| anyhow!("오디오 트랙 추가 실패: {e:?}"))?;
        if let Some(s) = self.sessions.get_mut(peer) {
            s.local_track = Some(track);
        }
        Ok(())
    }

    /// 화면 공유 영상 트랙을 연결에 붙인다. 오디오 트랙과 같은 때에 붙인다.
    ///
    /// 연결마다 영상 소스가 따로 있어 느린 친구가 나머지를 늦추지 않는다 ([`crate::fanout`]). 공유하지 않을 때는 소스에 프레임이 들어가지 않아
    /// 영상 데이터가 나가지 않는다. 연결마다 인코더가 따로 있어서, 친구마다 그 회선에 맞는 화질로 간다.
    ///
    /// `offer`는 내가 응답하는 쪽일 때 상대가 고른 코덱과 제안에 든 코덱 이름이다 ([`screen_codecs`]).
    fn add_screen_track(
        &mut self,
        peer: &PublicKey,
        pc: &PeerConnection,
        offer: Option<(Option<&str>, &[String])>,
    ) -> Result<()> {
        let outlet = self.share.pictures.outlet();
        let track = self
            .factory
            .create_video_track(SCREEN_TRACK, outlet.source());
        let track_for_restore = track.clone();
        let track_id = track.id();
        let sender = pc
            .add_track(MediaStreamTrack::Video(track), &["jojal"])
            .map_err(|e| anyhow!("화면 공유 트랙 추가 실패: {e:?}"))?;
        // 코덱 순서를 정한다. 두 기기가 협상해서 실제 코덱을 고른다.
        let codecs = screen_codecs(
            receiver_video_codecs(&self.factory),
            self.share_settings.codec,
            &self.encoders,
            offer,
        );
        let transceiver = pc
            .transceivers()
            .into_iter()
            .find(|t| t.sender().track().is_some_and(|tr| tr.id() == track_id));
        match transceiver {
            Some(t) => {
                if let Err(e) = t.set_codec_preferences(codecs) {
                    log::warn!("화면 공유 코덱 순서 정하기 실패: {e:?}");
                }
            }
            None => log::warn!("화면 공유 트랙의 송수신 자리를 찾지 못함"),
        }
        if let Some(s) = self.sessions.get_mut(peer) {
            s.video_sender = Some(sender);
            s.screen_track = Some(track_for_restore);
            s.outlets.push(outlet);
        }
        Ok(())
    }

    /// 화면 공유 소리 트랙을 연결에 붙인다. 화면 트랙 바로 뒤에 붙여서, 응답하는 쪽도 제안의
    /// 두 번째 소리 자리를 쓴다 (마이크가 첫 번째 자리).
    ///
    /// 받는 쪽이 마이크 소리와 구별하도록 다른 스트림 이름([`SHARE_AUDIO_STREAM`])으로 보낸다.
    fn add_share_audio_track(&mut self, peer: &PublicKey, pc: &PeerConnection) -> Result<()> {
        let track = self
            .factory
            .create_audio_track(SHARE_AUDIO_TRACK, self.share.audio_source.clone());
        let sender = pc
            .add_track(MediaStreamTrack::Audio(track), &[SHARE_AUDIO_STREAM])
            .map_err(|e| anyhow!("공유 소리 트랙 추가 실패: {e:?}"))?;
        if let Some(s) = self.sessions.get_mut(peer) {
            s.share_audio_sender = Some(sender);
        }
        Ok(())
    }

    /// 공유 소리의 비트레이트 상한을 올린다 (Opus 기본 32kbps는 목소리용). 협상이 끝난 뒤에 부른다.
    fn apply_share_audio_params(&self, peer: &PublicKey) {
        let Some(sender) = self
            .sessions
            .get(peer)
            .and_then(|s| s.share_audio_sender.as_ref())
        else {
            return;
        };
        let mut params = sender.parameters();
        let Some(encoding) = params.encodings.first_mut() else {
            log::debug!("공유 소리 인코딩 자리가 아직 없음");
            return;
        };
        encoding.max_bitrate = Some(SHARE_AUDIO_MAX_BITRATE);
        // 소리 소스는 넣은 소리가 없으면 10ms마다 조용한 소리를 넣으므로, 녹음해 넣는 동안에만
        // 보낸다. 켜 두면 공유하지 않을 때도 친구마다 조용한 소리를 압축해 보낸다 (#173).
        encoding.active = self.share.sending_audio();
        if let Err(e) = sender.set_parameters(params) {
            log::warn!("공유 소리 비트레이트 정하기 실패: {e:?}");
        }
    }

    fn apply_share_audio_params_all(&self) {
        for peer in self.sessions.keys() {
            self.apply_share_audio_params(peer);
        }
    }

    /// 화면 공유 영상의 최대 비트레이트, 최대 fps, 낮추는 방식을 정한다.
    /// 협상이 끝난 뒤와 공유 fps가 바뀔 때 부른다.
    fn apply_video_params(&self, peer: &PublicKey) {
        let Some(sender) = self
            .sessions
            .get(peer)
            .and_then(|s| s.video_sender.as_ref())
        else {
            return;
        };
        if self.sessions.get(peer).is_some_and(|s| s.forwarding_to) {
            // 받은 화면을 그대로 넘기는 자리는 크기나 비트레이트를 바꿀 수 없다.
            return;
        }
        let mut params = sender.parameters();
        if params.encodings.is_empty() {
            log::debug!("화면 공유 인코딩 설정이 아직 없음");
            return;
        }
        let session = self.sessions.get(peer);
        let max_bitrate = self.roomy_link_cap(peer);
        // 신호가 약해서 낮춘 해상도가 있으면 그 크기로 보낸다 (#167).
        let height = self.share_size.map(|(_, h)| h).unwrap_or(0) as f64;
        let wanted = session
            .and_then(|s| s.ladder.as_ref())
            .filter(|l| Some(l.source()) == self.link_height(peer))
            .and_then(Ladder::lowered)
            .or(self.link_height(peer));
        let scale = match wanted {
            Some(h) if h > 0 => (height / h as f64).max(1.0),
            _ => 1.0,
        };
        let codec = session.and_then(|s| self.wanted_codec(s, &params));
        for enc in &mut params.encodings {
            enc.codec_payload_type = codec;
            enc.max_bitrate = Some(max_bitrate);
            enc.max_framerate = Some(self.share_fps as f64);
            enc.scale_resolution_down_by = Some(scale);
        }
        params.set_degradation_preference(self.share_settings.quality.degradation());
        if let Err(e) = sender.set_parameters(params) {
            log::warn!("화면 공유 화질 설정 실패: {e:?}");
        }
    }

    /// 공유를 시작할 때 혼잡 제어 추정을 다시 정한다.
    ///
    /// 통화 중 공유를 껐다 켜면 그 사이 소리만 보내 추정이 아주 낮아져 있어서, 그대로 두면
    /// libwebrtc가 fps를 크게 깎고 늦게 되돌린다. 잰 업로드가 있으면 그 값으로 시작한다.
    fn reset_share_start_bitrate(&mut self) {
        let now = Instant::now();
        let measured = self
            .uplink
            .current(now)
            .and_then(|u| (u.basis != crate::relay::UplinkBasis::Rough).then_some(u.bps));
        let viewers = self.sessions.values().filter(|s| s.connected).count();
        let cap = self.share_max_bitrate();
        for s in self.sessions.values() {
            let start = crate::quality::share_start_bitrate(
                measured,
                viewers,
                cap,
                s.relayed.then_some(TURN_MAX_BITRATE_BPS),
                self.share_settings.start_bitrate_bps,
            );
            log::info!(
                "{}에게 공유 시작 비트레이트 {:.2}Mbps",
                self.name(&s.peer),
                start as f64 / 1e6
            );
            if let Err(e) = s.pc.set_bitrate(BitrateSettings {
                min_bitrate_bps: Some(start),
                start_bitrate_bps: Some(start),
                max_bitrate_bps: None,
            }) {
                log::debug!("시작 비트레이트 설정 실패: {e:?}");
            }
        }
        self.start_floor.begin(now);
    }

    /// 공유 시작 때 건 비트레이트 바닥을 푼다 (그 뒤로는 혼잡 제어가 정한다).
    fn lift_start_floor(&mut self) {
        if !self.start_floor.take_expired(Instant::now()) {
            return;
        }
        for s in self.sessions.values() {
            if let Err(e) = s.pc.set_bitrate(BitrateSettings::default()) {
                log::debug!("비트레이트 바닥 풀기 실패: {e:?}");
            }
        }
    }

    /// 지금 공유하는 화면 크기와 fps에서 친구 한 명에게 보낼 비트레이트 상한 (bps).
    fn share_max_bitrate(&self) -> u64 {
        self.share_settings
            .max_bitrate_for(self.share_size, self.share_fps)
    }

    /// 공유 중 1초마다: 친구 연결마다 숫자를 읽어 해상도 단계를 맞춘다.
    async fn check_share_links(&mut self) {
        self.refresh_share_codec();
        // 화면에서 새로 찍힌 장 수 (화면이 거의 안 바뀌면 적다)
        let now = Instant::now();
        let captured_fps = self.share.counters().and_then(|c| {
            let fps = self.last_capture.as_ref().and_then(|(at, prev)| {
                let secs = now.duration_since(*at).as_secs_f64();
                (secs > 0.0 && c.frames >= prev.frames)
                    .then(|| (c.frames - prev.frames) as f64 / secs)
            });
            self.last_capture = Some((now, c));
            fps
        });
        let links: Vec<(PublicKey, PeerConnection)> = self
            .sessions
            .values()
            .filter(|s| s.connected && !s.forwarding_to)
            .map(|s| (s.peer, s.pc.clone()))
            .collect();
        for (peer, pc) in links {
            let Ok(raw) = pc.get_stats().await else {
                continue;
            };
            let Some(s) = self.sessions.get_mut(&peer) else {
                continue;
            };
            s.pulse.read(Instant::now(), heard(&raw));
            let stats = summarize(&raw, s.camera_mid.as_deref(), &mut s.ladder_history);
            self.on_share_link(peer, &stats, captured_fps, Instant::now());
        }
        self.replace_silent_forwarder(Instant::now());
    }

    /// 내 화면을 대신 보내던 친구가 조용하면 다른 사람으로 바꾼다 (#240).
    ///
    /// 인터넷이 끊긴 연결은 15초쯤 지나야 실패했다고 나온다. 그동안 그 친구를 거쳐 보던 사람 모두의 화면이
    /// 멈춘다. 연결은 돌아올 수 있으므로 그대로 둔다.
    fn replace_silent_forwarder(&mut self, now: Instant) {
        let Some(forwarder) = self.planner.current().and_then(|(_, p)| p.forwarder()) else {
            return;
        };
        let Some(s) = self.sessions.get_mut(forwarder) else {
            return;
        };
        if s.pulse.stopped(now, FORWARDER_PATIENCE) {
            log::info!("화면을 대신 보내던 {} 가 조용해서 바꿈", s.peer.short());
            s.unsteady_until = Some(now + UNSTEADY_FOR);
            self.replan();
        }
    }

    /// 1초마다 잰 이 연결의 숫자로 해상도를 낮추거나 되돌린다 (#167).
    ///
    /// 화질을 "선명하게"로 정했거나, 받은 화면을 넘기는 자리면 손대지 않는다.
    fn on_share_link(
        &mut self,
        peer: PublicKey,
        stats: &CallStats,
        captured_fps: Option<f64>,
        now: Instant,
    ) {
        if !self.sharing {
            return;
        }
        if let Some(room) = stats.available_outgoing_bps {
            self.on_camera_room(peer, room);
        }
        self.fit_share_bitrate(&peer, stats, now);
        if self.share_settings.quality == ShareQuality::Sharp {
            return;
        }
        let cap = self.link_cap(&peer) as f64;
        let (Some(mut sample), Some(source)) =
            (Sample::from_stats(stats, cap), self.link_height(&peer))
        else {
            return;
        };
        sample.captured_fps = captured_fps;
        if let Some(room) = &mut sample.headroom_bps {
            // 화면이 쓸 수 있는 것은 카메라 몫을 뺀 나머지다.
            *room = (*room - self.camera_bps(&peer) as f64).max(0.0);
        }
        let fps = self.share_fps as f64;
        let name = self.name(&peer);
        let Some(s) = self.sessions.get_mut(&peer) else {
            return;
        };
        if s.forwarding_to {
            return;
        }
        // 화면 크기나 길(TURN)이 바뀌면 처음부터 다시 본다.
        let ladder = match &mut s.ladder {
            Some(l) if l.source() == source => l,
            slot => slot.insert(Ladder::new(source, fps)),
        };
        let resized = ladder.sample(now, sample);
        // 해상도를 바꾸면 어차피 새로 시작하므로 묶임 풀기는 따로 하지 않는다.
        let unstick = ladder.take_unstick() && !resized;
        let height = ladder.lowered();
        let notice = ladder.notice(now);
        if resized {
            match height {
                Some(h) => log::info!(
                    "신호에 맞춰 {name}에게 보내는 화면을 {h}p로 바꿈 ({:.0}fps, {:.2}Mbps, 여유 {:.2}Mbps)",
                    sample.fps,
                    sample.bitrate_bps / 1e6,
                    sample.headroom_bps.unwrap_or(0.0) / 1e6
                ),
                None => log::info!(
                    "{name}에게 보내는 화면을 원래 크기로 되돌림 (여유 {:.2}Mbps)",
                    sample.headroom_bps.unwrap_or(0.0) / 1e6
                ),
            }
        }
        if unstick {
            log::info!(
                "{name}에게 보내는 화면이 여유({:.2}Mbps)가 있는데도 {:.0}fps에 묶여 있어 다시 맞춤",
                sample.headroom_bps.unwrap_or(0.0) / 1e6,
                sample.fps
            );
        }
        if resized || unstick {
            self.reset_video_adaptation(&peer);
            self.apply_video_params(&peer);
        }
        // 안내 글은 화질보다 느긋하게 바뀐다 (올라간 것은 몇 초 이어진 뒤에).
        if let Some(height) = notice {
            self.send_control(&peer, &ControlMessage::ShareLowered { height });
            self.emit(CallEvent::ShareLowered { name, height });
        }
    }

    /// 화면 크기나 길이 바뀌어 맞지 않게 된 단계를 버린다. 낮춘 채였으면 원래대로라고 알린다.
    fn drop_stale_ladders(&mut self) {
        let stale: Vec<(PublicKey, bool)> = self
            .sessions
            .values()
            .filter_map(|s| {
                let l = s.ladder.as_ref()?;
                (Some(l.source()) != self.link_height(&s.peer))
                    .then(|| (s.peer, l.noticed().is_some()))
            })
            .collect();
        for (peer, was_lowered) in stale {
            if let Some(s) = self.sessions.get_mut(&peer) {
                s.ladder = None;
            }
            if was_lowered {
                self.send_control(&peer, &ControlMessage::ShareLowered { height: None });
                self.emit(CallEvent::ShareLowered {
                    name: self.name(&peer),
                    height: None,
                });
            }
        }
    }

    /// libwebrtc가 그동안 깎아 둔 프레임·해상도 제한을 새로 시작하게 한다.
    ///
    /// 망이 풀려도 libwebrtc가 "대역폭 때문"이라며 프레임을 묶어 두는 일이 있다 (시험 망에서
    /// 1080p 20fps, 540p 2fps에 머묾). 낮추는 방식을 바꾸면 libwebrtc가 제한을 지우므로, 잠깐 다른
    /// 방식으로 바꿨다가 [`Self::apply_video_params`]가 원래 방식으로 되돌린다.
    fn reset_video_adaptation(&self, peer: &PublicKey) {
        #[cfg(test)]
        self.adaptation_resets.lock().unwrap().push(*peer);
        let Some(sender) = self
            .sessions
            .get(peer)
            .and_then(|s| s.video_sender.as_ref())
        else {
            return;
        };
        let mut params = sender.parameters();
        let other = if self.share_settings.quality.degradation()
            == DegradationPreference::MaintainResolution
        {
            DegradationPreference::MaintainFramerate
        } else {
            DegradationPreference::MaintainResolution
        };
        params.set_degradation_preference(other);
        if let Err(e) = sender.set_parameters(params) {
            log::debug!("화면 공유 낮추기 상태 새로 시작 실패: {e:?}");
        }
    }

    /// 이 연결의 비트레이트 상한 (TURN이면 1.5Mbps까지). 업로드가 모자란지는 이 값으로 본다.
    fn link_cap(&self, peer: &PublicKey) -> u64 {
        if self.sessions.get(peer).is_some_and(|s| s.relayed) {
            self.share_max_bitrate().min(TURN_MAX_BITRATE_BPS)
        } else {
            self.share_max_bitrate()
        }
    }

    /// 압축기에 줄 상한. 보는 사람이 적고 업로드에 여유가 있으면 [`Self::link_cap`]보다 크다 (#247).
    fn roomy_link_cap(&self, peer: &PublicKey) -> u64 {
        let set = self.sessions.get(peer).map_or(0, |s| s.share_cap);
        let base = self.link_cap(peer);
        set.clamp(base, self.most_link_cap(peer))
    }

    /// 여유가 넉넉할 때 이 연결에 쓸 수 있는 가장 큰 상한
    fn most_link_cap(&self, peer: &PublicKey) -> u64 {
        let base = self.link_cap(peer);
        // 받은 화면을 그대로 넘기므로, 크게 보내면 대신 넘겨 주는 친구의 업로드가 는다.
        let forwarded = (self.planner.current()).is_some_and(|(_, p)| p.forwarder().is_some());
        let relayed = self.sessions.get(peer).is_some_and(|s| s.relayed);
        if forwarded || relayed || !self.share_settings.max_bitrate_auto {
            return base;
        }
        crate::quality::most_bitrate(base, self.viewers())
    }

    /// 지금 이어져 있는 사람 수
    fn viewers(&self) -> usize {
        self.sessions.values().filter(|s| s.connected).count()
    }

    /// 1초마다 잰 여유에 맞춰 이 연결의 상한을 다시 정한다.
    fn fit_share_bitrate(&mut self, peer: &PublicKey, stats: &CallStats, now: Instant) {
        // 더 크게 압축하면 CPU도 더 들므로, CPU가 모자라면 여유가 없는 것으로 본다.
        let busy = (stats.video_send.as_ref()).is_some_and(|v| v.limited_by == "CPU");
        let room = stats.available_outgoing_bps.filter(|_| !busy);
        let camera = self.camera_bps(peer) as f64;
        let room = room.map_or(0.0, |room| room - camera);
        let (base, most) = (self.link_cap(peer), self.most_link_cap(peer));
        let viewers = self.viewers();
        let Some(s) = self.sessions.get_mut(peer).filter(|s| !s.forwarding_to) else {
            return;
        };
        let resting =
            (s.share_short).is_some_and(|at| now.saturating_duration_since(at) < CAP_REST);
        let limit = if resting {
            s.share_cap.clamp(base, most)
        } else {
            most
        };
        let cap = crate::quality::roomy_bitrate(base, limit, room, s.share_cap, viewers);
        if busy || cap < s.share_cap.min(most) {
            s.share_short = Some(now);
        }
        if cap != s.share_cap {
            s.share_cap = cap;
            log::info!(
                "{}에게 보내는 화면의 상한 {:.1}Mbps",
                self.name(peer),
                cap as f64 / 1e6
            );
            self.apply_video_params(peer);
        }
    }

    /// 이 연결로 보낼 수 있는 가장 큰 세로 픽셀 (TURN이면 720p까지).
    fn link_height(&self, peer: &PublicKey) -> Option<u32> {
        let height = self.share_size.map(|(_, h)| h).filter(|h| *h > 0)?;
        let relayed = self.sessions.get(peer).is_some_and(|s| s.relayed);
        Some(if relayed {
            height.min(TURN_MAX_HEIGHT)
        } else {
            height
        })
    }

    /// 협상이 끝나면 부른다: 협상한 첫 코덱과, 상대가 코덱을 직접 골랐는지 기억한다.
    fn remember_codec(&mut self, peer: &PublicKey, by_hand: bool) {
        if let Some(s) = self.sessions.get_mut(peer) {
            s.first_codec = s
                .video_sender
                .as_ref()
                .and_then(|v| v.parameters().codecs.first().map(|c| c.payload_type));
            s.codec_by_hand = by_hand;
        }
    }

    /// 이 연결로 내 화면을 보낼 코덱의 페이로드 번호 (`None`이면 협상한 첫 코덱).
    ///
    /// 누가 내 화면을 대신 넘기는 동안에는 지금 코덱을 지킨다. 포워더는 첫 키프레임의 코덱으로
    /// 시청자 자리를 끼우므로 도중에 바뀌면 넘기지 못한다.
    fn wanted_codec(&self, s: &Session, params: &RtpParameters) -> Option<u8> {
        let now = params.encodings.first()?.codec_payload_type;
        let forwarded = self
            .planner
            .current()
            .is_some_and(|(_, plan)| plan.forwarder().is_some());
        if forwarded {
            return now;
        }
        // 한 번 바꾼 뒤에는 첫 코덱도 번호로 정해야 돌아간다.
        let back = now.and(s.first_codec);
        if s.codec_by_hand {
            return back;
        }
        let viewers = self.sessions.values().filter(|s| s.connected).count();
        crate::quality::sending_codec(
            self.share_settings.codec,
            &self.encoders,
            &params.codecs,
            viewers,
            self.threads,
        )
        .or(back)
    }

    /// 보는 사람 수가 바뀌어 보낼 코덱이 달라졌으면 다시 정한다.
    fn refresh_share_codec(&self) {
        for (peer, s) in &self.sessions {
            let Some(sender) = s.video_sender.as_ref().filter(|_| !s.forwarding_to) else {
                continue;
            };
            let params = sender.parameters();
            let Some(now) = params.encodings.first().map(|e| e.codec_payload_type) else {
                continue;
            };
            let wanted = self.wanted_codec(s, &params);
            if now != wanted {
                let codec = params
                    .codecs
                    .iter()
                    .find(|c| wanted.is_none_or(|pt| pt == c.payload_type))
                    .map_or("?", |c| c.mime_type.as_str());
                log::info!("{}에게 화면을 보내는 코덱을 바꿈: {codec}", self.name(peer));
                self.apply_video_params(peer);
            }
        }
    }

    fn apply_video_params_all(&self) {
        for peer in self.sessions.keys() {
            self.apply_video_params(peer);
        }
    }

    /// 친구별 통계. 이름 순으로 돌려준다.
    async fn read_stats(&mut self) -> Vec<PeerStats> {
        let mut out = Vec::new();
        let peers: Vec<(PublicKey, PeerConnection)> = self
            .sessions
            .values()
            .map(|s| (s.peer, s.pc.clone()))
            .collect();
        for (peer, pc) in peers {
            let stats = match pc.get_stats().await {
                Ok(raw) => match self.sessions.get_mut(&peer) {
                    Some(s) => {
                        let share = s.share_audio.as_ref().map(|t| t.id());
                        let mut stats =
                            summarize(&raw, s.camera_mid.as_deref(), &mut s.stats_history);
                        (stats.voice_level, stats.share_level) =
                            heard_levels(&raw, share.as_deref(), &mut s.stats_history);
                        stats
                    }
                    None => continue,
                },
                Err(e) => {
                    log::debug!("통계 읽기 실패: {e:?}");
                    CallStats::default()
                }
            };
            out.push(PeerStats {
                name: self.name(&peer),
                stats,
                encryption: self.keys.state_of(&peer.to_string()),
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// 내 공유 상태가 바뀌었을 때: 모두에게 알리고, 멈췄으면 UI에 알린다.
    fn on_share_changed(&mut self, sharing: bool, reason: Option<String>) {
        if sharing {
            self.tell_share_sound(self.share.has_audio());
        } else {
            self.share_sound = None;
        }
        if self.sharing == sharing {
            return;
        }
        self.sharing = sharing;
        if sharing {
            self.turn.start_mine(now_ms());
        } else {
            self.turn.stop_mine();
        }
        // 공유를 새로 켜면 원래 크기부터 다시 본다.
        for s in self.sessions.values_mut() {
            s.ladder = None;
            s.share_cap = 0;
            s.share_short = None;
        }
        for s in self.sessions.values_mut() {
            s.camera_tight = false;
        }
        self.apply_camera_params_all();
        let msg = self.share_message();
        for peer in self.sessions.keys() {
            self.send_control(peer, &msg);
        }
        if sharing {
            self.share_started = Some(Instant::now());
            self.reset_share_start_bitrate();
        } else {
            self.share_started = None;
            self.planner.reset();
            self.resume_all_direct();
            self.probed.clear();
            self.probing = None;
            self.capacity_forward = false;
            self.limited_since = None;
            self.apply_share_audio_params_all();
        }
        if !sharing {
            self.emit(CallEvent::ShareStopped { reason });
        }
        self.settle_share();
    }

    fn share_message(&self) -> ControlMessage {
        ControlMessage::Share {
            sharing: self.sharing,
            since: self.turn.mine(),
        }
    }

    /// 이제 새 캡처를 띄운다.
    fn on_share_opening(&mut self, picking: bool) {
        self.share_over = false;
        self.picking = picking;
    }

    /// 캡처가 떴다. 고르기 화면이 아니면 이때부터 공유다.
    fn on_share_opened(&mut self, fps: Option<u32>) {
        if !self.may_share() {
            return;
        }
        if let Some(fps) = fps {
            self.share_fps = fps;
            self.apply_video_params_all();
        }
        if !self.picking {
            self.on_share_changed(true, None);
        }
    }

    /// 내 캡처가 끝났다 (내가 멈췄거나 창이 닫힘).
    fn on_share_ended(&mut self, reason: Option<String>) {
        if std::mem::replace(&mut self.share_over, true) {
            return;
        }
        if self.sharing {
            self.on_share_changed(false, reason);
        } else {
            // 고르기 화면을 닫는 등, 알리기 전에 끝났다.
            self.emit(CallEvent::ShareStopped { reason });
        }
    }

    /// 내 캡처를 이어 가도 되는지. 그사이 다른 친구가 시작했거나 이미 끝난 캡처면 멈춘다.
    fn may_share(&mut self) -> bool {
        if let Some(friend) = self.shown_sharer {
            self.give_way(friend);
            return false;
        }
        if self.share_over {
            self.share.stop();
        }
        !self.share_over
    }

    /// 다른 사람이 먼저 공유하고 있어서 내 공유(나 고르기)를 멈춘다. 공유하지 않으면 아무 일도 없다.
    fn give_way(&mut self, to: PublicKey) {
        let stopped = self.share.stop();
        if !stopped && !self.sharing {
            return;
        }
        let who = if self.friends.contains(&to) {
            format!("{} 님", self.name(&to))
        } else {
            "다른 사람".to_owned()
        };
        log::info!("{who}이 먼저 공유하고 있어서 내 공유를 멈춤");
        self.on_share_ended(Some(format!("{who}이 먼저 공유하고 있어요")));
    }

    /// 친구가 화면 공유를 켜거나 껐다고 알림.
    fn on_remote_share(&mut self, peer: PublicKey, sharing: bool, since: Option<u64>) {
        if sharing {
            self.turn.start(peer, since, now_ms());
        } else {
            self.turn.stop(&peer);
            self.remote_share_sound.remove(&peer);
            self.remote_plans.remove(&peer);
            self.on_sharer_gone(peer);
        }
        self.settle_share();
    }

    /// 나와 이어지지 않은 사람이 먼저 공유하고 있다고 친구가 알려 줌.
    fn on_share_busy(&mut self, key: &str, since: u64) {
        let Ok(winner) = key.parse::<PublicKey>() else {
            return;
        };
        // 이어진 사람의 공유는 내가 직접 안다. 친구가 멈춘 것을 아직 모르고 알려 줬을 수 있다.
        let known = winner == self.me || self.sessions.get(&winner).is_some_and(|s| s.connected);
        if !known && self.turn.loses_to(since, winner) {
            self.give_way(winner);
        }
    }

    /// 누가 공유할 차례인지 다시 보고, 바뀌었으면 알린다. 내가 밀렸으면 멈춘다.
    fn settle_share(&mut self) {
        if self.closing {
            return;
        }
        let friend = self.turn.friend();
        let shown = friend.map(|(_, k)| k);
        if shown != self.shown_sharer {
            let before = std::mem::replace(&mut self.shown_sharer, shown);
            self.share.set_taken_by(shown.map(|k| self.name(&k)));
            for (who, sharing) in [(before, false), (shown, true)] {
                if let Some(k) = who {
                    if sharing {
                        self.emit_share_sound(k);
                    }
                    let name = self.name(&k);
                    self.emit(CallEvent::RemoteShare { name, sharing });
                }
            }
        }
        let Some((since, winner)) = friend else {
            return;
        };
        for loser in self.turn.losers_to_tell() {
            let key = winner.to_string();
            self.send_control(&loser, &ControlMessage::ShareBusy { key, since });
        }
        self.give_way(winner);
    }

    /// 화면에 보여 줄 친구의 공유에 소리가 있는지 알린다. 옛 앱은 알려 주지 않으므로 그때는 말이 없다.
    fn emit_share_sound(&self, peer: PublicKey) {
        if let Some(&on) = self.remote_share_sound.get(&peer) {
            let name = self.name(&peer);
            self.emit(CallEvent::RemoteShareSound { name, on });
        }
    }

    /// 내 공유가 소리와 함께 가는지 모두에게 알린다. 알린 것과 같으면 다시 알리지 않는다.
    fn tell_share_sound(&mut self, on: bool) {
        if self.share_sound == Some(on) {
            return;
        }
        self.share_sound = Some(on);
        for peer in self.sessions.keys() {
            self.send_control(peer, &ControlMessage::ShareSound { on });
        }
    }

    /// 공유 소리(컴퓨터 소리)를 녹음하지 못함. 화면은 그대로 보낸다.
    fn on_share_audio_problem(&mut self, reason: String) {
        if self.share_sound.is_some() {
            self.tell_share_sound(false);
        }
        self.emit(CallEvent::Warning(format!(
            "컴퓨터 소리는 보내지 못해요 ({reason}). 화면만 공유해요."
        )));
    }

    fn on_capture_event(&mut self, ev: CaptureEvent) {
        if !self.may_share() {
            return;
        }
        match ev {
            CaptureEvent::Started { width, height } => {
                // 소리는 첫 화면과 함께 시작한다 (맥 고르기 화면에서 고르는 동안에는 보내지 않음)
                self.share.start_audio();
                self.apply_share_audio_params_all();
                self.share_size = Some((width, height));
                // 비트레이트 상한이 화면 크기를 따르고, TURN 쪽은 크기도 줄이므로 모두 다시 맞춘다.
                self.apply_video_params_all();
                if self.picking {
                    // 고르기 화면에서 이제 골랐다.
                    self.on_share_changed(true, None);
                }
                self.emit(CallEvent::ShareStarted { width, height })
            }
            CaptureEvent::Resized { width, height } => {
                self.share_size = Some((width, height));
                self.drop_stale_ladders();
                self.apply_video_params_all();
                self.emit(CallEvent::ShareResized { width, height })
            }
            CaptureEvent::Failed(reason) => {
                // 캡처 스레드는 스스로 끝났으니 정리만 한다.
                self.share.stop();
                self.on_share_ended(Some(reason));
            }
        }
    }

    /// 제어 채널이 열려 있으면 메시지를 보낸다 (안 열렸으면 열릴 때 지금 상태를 보낸다).
    fn send_control(&self, peer: &PublicKey, msg: &ControlMessage) {
        #[cfg(test)]
        self.control_log.lock().unwrap().push((*peer, msg.clone()));
        let Some(dc) = self
            .sessions
            .get(peer)
            .and_then(|s| s.control_channel.as_ref())
        else {
            return;
        };
        if dc.state() != DataChannelState::Open {
            return;
        }
        if let Err(e) = dc.send(&msg.encode(), true) {
            log::warn!("제어 메시지 보내기 실패: {e:?}");
        }
    }

    /// 받은 공유 소리의 크기를 바꾼다. 지금 이어진 모두에게, 그리고 앞으로 이어질 사람에게도 쓴다.
    fn set_share_volume(&mut self, volume: f32) {
        if volume.is_nan() {
            return;
        }
        self.share_volume = volume.clamp(0.0, MAX_SHARE_VOLUME);
        for track in self
            .sessions
            .values()
            .filter_map(|s| s.share_audio.as_ref())
        {
            track.set_volume(self.share_volume.into());
        }
    }

    /// 음소거를 바꾼다. 트랙을 끄면 libwebrtc가 조용한 소리를 대신 보낸다.
    fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        for s in self.sessions.values() {
            if let Some(track) = &s.local_track {
                track.set_enabled(!muted);
            }
        }
    }

    /// 피어 연결을 만들고 콜백을 붙인다.
    fn new_session(&mut self, peer: PublicKey, offerer: bool) -> Result<PeerConnection> {
        self.generation += 1;
        let generation = self.generation;
        let pc = self
            .factory
            .create_peer_connection(self.rtc_config.clone())
            .map_err(|e| anyhow!("피어 연결 만들기 실패: {e:?}"))?;
        // 대역폭 추정을 너무 낮은 값에서 시작하면 공유 첫 몇 초가 흐리다.
        if let Err(e) = pc.set_bitrate(BitrateSettings {
            min_bitrate_bps: None,
            start_bitrate_bps: Some(self.share_settings.start_bitrate_bps),
            max_bitrate_bps: None,
        }) {
            log::debug!("시작 비트레이트 설정 실패: {e:?}");
        }

        let tx = self.pc_tx.clone();
        pc.on_ice_candidate(Some(Box::new(move |c: IceCandidate| {
            let _ = tx.send((
                generation,
                PcEvent::Candidate {
                    mid: c.sdp_mid(),
                    mline_index: c.sdp_mline_index(),
                    candidate: c.candidate(),
                },
            ));
        })));
        let tx = self.pc_tx.clone();
        pc.on_connection_state_change(Some(Box::new(move |state| {
            let _ = tx.send((generation, PcEvent::State(state)));
        })));
        let tx = self.pc_tx.clone();
        pc.on_data_channel(Some(Box::new(move |dc| {
            let _ = tx.send((generation, PcEvent::DataChannel(dc)));
        })));
        let tx = self.pc_tx.clone();
        pc.on_track(Some(Box::new(move |ev| {
            let of = |id: &str| ev.streams.iter().any(|s| s.id() == id);
            let (share, camera) = (of(SHARE_AUDIO_STREAM), of(camera::STREAM));
            let _ = tx.send((
                generation,
                PcEvent::Track {
                    track: ev.track,
                    share,
                    camera,
                },
            ));
        })));

        self.sessions.insert(
            peer,
            Session {
                outlets: vec![],
                alive: Alive::default(),
                generation,
                peer,
                pc: pc.clone(),
                offerer,
                remote_session: None,
                data_channel: None,
                control_channel: None,
                probe_channel: None,
                probe_rx: None,
                local_track: None,
                video_sender: None,
                camera_sender: None,
                camera_mid: None,
                camera_want: None,
                camera_asked: None,
                camera_sending: None,
                camera_tight: false,
                remote_camera_sent: false,
                share_audio_sender: None,
                share_audio: None,
                remote_video_sent: false,
                stats_history: StatsHistory::default(),
                ladder: None,
                share_cap: 0,
                share_short: None,
                ladder_history: StatsHistory::default(),
                uplink_history: Default::default(),
                relayed: false,
                pulse: Pulse::new(Instant::now()),
                away: false,
                doubt: None,
                unsteady_until: None,
                started: Instant::now(),
                connected: false,
                sender_cryptors: Vec::new(),
                receiver_cryptors: Vec::new(),
                video_sender_cryptor: None,
                video_receiver: None,
                screen_track: None,
                tap: None,
                direct_paused: false,
                first_codec: None,
                codec_by_hand: false,
                forwarding_to: false,
                receiving_via: None,
                retired_cryptors: Vec::new(),
                inbox: Inbox::new(),
            },
        );
        Ok(pc)
    }

    async fn start_offer(&mut self, peer: PublicKey) -> Result<()> {
        let pc = self.new_session(peer, true)?;
        self.add_audio_track(&peer, &pc)?;
        self.add_screen_track(&peer, &pc, None)?;
        self.add_share_audio_track(&peer, &pc)?;
        self.add_camera_track(&peer, &pc)?;
        let dc = pc
            .create_data_channel("jojal", DataChannelInit::default())
            .map_err(|e| anyhow!("데이터 채널 만들기 실패: {e:?}"))?;
        self.attach_data_channel(&peer, dc);
        self.open_control_channel(&peer, &pc)?;
        let offer = pc
            .create_offer(OfferOptions {
                // 기본값(Some(false))이면 "보내기만" 제안이 되어 상대 소리를 받지 못한다.
                offer_to_receive_audio: None,
                offer_to_receive_video: None,
                ..OfferOptions::default()
            })
            .await
            .map_err(|e| anyhow!("제안 만들기 실패: {e:?}"))?;
        pc.set_local_description(offer.clone())
            .await
            .map_err(|e| anyhow!("내 SDP 설정 실패: {e:?}"))?;
        self.attach_cryptors(&peer);
        self.signaling
            .send(
                peer,
                SignalBody::Offer {
                    sdp: offer.to_string(),
                    prefer: self.share_settings.codec.sdp_name().map(str::to_owned),
                },
            )
            .context("제안 보내기 실패")
    }

    fn attach_data_channel(&mut self, peer: &PublicKey, dc: DataChannel) {
        let Some(s) = self.sessions.get_mut(peer) else {
            return;
        };
        let generation = s.generation;
        let tx = self.pc_tx.clone();
        dc.on_state_change(Some(Box::new(move |state| {
            if state == DataChannelState::Open {
                let _ = tx.send((generation, PcEvent::DataChannelOpen));
            }
        })));
        let tx = self.pc_tx.clone();
        dc.on_message(Some(Box::new(move |buf| {
            let _ = tx.send((generation, PcEvent::Message(buf.data.to_vec())));
        })));
        // 콜백을 붙이기 전에 이미 열렸을 수도 있다.
        if dc.state() == DataChannelState::Open {
            let _ = self.pc_tx.send((generation, PcEvent::DataChannelOpen));
        }
        s.data_channel = Some(dc);
    }

    /// 제어 채널을 연다. 두 쪽이 같은 번호로 미리 약속해 각자 만드는(negotiated) 채널이라,
    /// 상대가 만든 채널을 넘겨받는 동안 첫 메시지를 놓치는 일이 없다.
    fn open_control_channel(&mut self, peer: &PublicKey, pc: &PeerConnection) -> Result<()> {
        let control = pc
            .create_data_channel(
                CONTROL_LABEL,
                DataChannelInit {
                    negotiated: true,
                    id: CONTROL_CHANNEL_ID,
                    ..DataChannelInit::default()
                },
            )
            .map_err(|e| anyhow!("제어 채널 만들기 실패: {e:?}"))?;
        self.attach_control_channel(peer, control);
        self.open_probe_channel(peer, pc);
        Ok(())
    }

    fn attach_control_channel(&mut self, peer: &PublicKey, dc: DataChannel) {
        let Some(s) = self.sessions.get_mut(peer) else {
            return;
        };
        let generation = s.generation;
        let tx = self.pc_tx.clone();
        dc.on_state_change(Some(Box::new(move |state| {
            if state == DataChannelState::Open {
                let _ = tx.send((generation, PcEvent::ControlOpen));
            }
        })));
        let tx = self.pc_tx.clone();
        dc.on_message(Some(Box::new(move |buf| {
            let _ = tx.send((generation, PcEvent::ControlMessage(buf.data.to_vec())));
        })));
        if dc.state() == DataChannelState::Open {
            let _ = self.pc_tx.send((generation, PcEvent::ControlOpen));
        }
        s.control_channel = Some(dc);
    }

    async fn on_pc_event(&mut self, peer: PublicKey, ev: PcEvent) {
        let Some(s) = self.sessions.get(&peer) else {
            return;
        };
        let offerer = s.offerer;
        let remote_video_sent = s.remote_video_sent;
        let was_connected = s.connected;
        let away = s.away;
        match ev {
            PcEvent::ProbeData(len) => self.on_probe_data(peer, len),
            PcEvent::ForwardStarted(codec) => self.on_forward_started(peer, codec),
            PcEvent::ForwardKeyFrameWanted => {
                self.send_control(&peer, &ControlMessage::KeyFrame);
            }
            PcEvent::Candidate {
                mid,
                mline_index,
                candidate,
            } => {
                // 모든 자리가 첫 자리의 길로 묶여(BUNDLE) 간다. 나머지 자리의 후보는 쓰이지 않는데도
                // 서버로 보내는 줄을 차지해, 사람이 많으면 다음 제안이 몇 초씩 늦는다 (#239).
                if mline_index > 0 {
                    return;
                }
                // IP 숨기기에서는 libwebrtc가 중계 후보만 만들지만, 혹시 다른 후보가 나와도 보내지 않는다.
                if self.hide_ip && !is_relay_candidate(&candidate) {
                    log::warn!("IP 숨기기 중이라 중계가 아닌 후보를 보내지 않음");
                    return;
                }
                let body = SignalBody::Candidate {
                    mid,
                    mline_index,
                    candidate,
                };
                if let Err(e) = self.signaling.send(peer, body) {
                    log::warn!("ICE 후보 보내기 실패: {e}");
                }
            }
            PcEvent::State(state) => {
                log::debug!("{} 연결 상태: {state:?}", peer.short());
                match state {
                    PeerConnectionState::Connected => {
                        let elapsed = s.started.elapsed();
                        if let Some(s) = self.sessions.get_mut(&peer) {
                            s.connected = true;
                        }
                        self.emit(CallEvent::Connected {
                            name: self.name(&peer),
                            elapsed,
                        });
                    }
                    PeerConnectionState::Failed => {
                        if away {
                            self.forget_if_server_lost(&peer);
                        }
                        self.teardown(&peer);
                        self.emit(CallEvent::ConnectionLost {
                            name: self.name(&peer),
                            reason: if was_connected {
                                "연결이 끊김".into()
                            } else {
                                "직접 연결 실패 (공유기 사이 구멍 뚫기 실패일 수 있음. STUN/TURN 서버 필요)".into()
                            },
                        });
                        // 서버와 끊겼으면 다시 붙었을 때 잇는다.
                        if !self.server_lost
                            && self.present.contains(&peer)
                            && self.i_offer_to(&peer)
                        {
                            self.retry.insert(peer, Instant::now() + RETRY_DELAY);
                        } else {
                            self.maybe_waiting();
                        }
                    }
                    _ => {}
                }
            }
            PcEvent::DataChannel(dc) => {
                if !offerer {
                    match dc.label().as_str() {
                        "jojal" => self.attach_data_channel(&peer, dc),
                        other => log::debug!("모르는 데이터 채널 '{other}' 무시"),
                    }
                }
            }
            PcEvent::ControlOpen => {
                // 지금 쓰는 내 키(와 곧 바꿀 키)를 먼저 준다. 그다음 모두의 키를 새로 바꾼다.
                let (index, key) = self.keys.current();
                self.send_key(&peer, index, &key);
                if let Some((index, key)) = self.keys.upcoming() {
                    self.send_key(&peer, index, &key);
                }
                self.rekey = true;
                // 연결 전에 공유를 시작했을 수 있으니 지금 상태를 알려 준다.
                if self.sharing {
                    if let Some(on) = self.share_sound {
                        self.send_control(&peer, &ControlMessage::ShareSound { on });
                    }
                    self.send_control(&peer, &self.share_message());
                }
                if self.camera_on {
                    self.send_control(&peer, &ControlMessage::Camera { on: true });
                }
                if let Some((up, _)) = self.announced_uplink {
                    self.send_control(&peer, &uplink_message(&up, &self.announced_turn));
                }
            }
            PcEvent::ControlMessage(data) if !self.allow_message(&peer) => {
                log::debug!(
                    "{} 제어 메시지가 너무 잦아 버림 ({} 바이트)",
                    peer.short(),
                    data.len()
                );
            }
            PcEvent::ControlMessage(data) => match ControlMessage::decode(&data) {
                Some(ControlMessage::Share { sharing, since }) => {
                    self.on_remote_share(peer, sharing, since)
                }
                Some(ControlMessage::ShareBusy { key, since }) => self.on_share_busy(&key, since),
                Some(ControlMessage::ShareSound { on }) => {
                    self.remote_share_sound.insert(peer, on);
                    if self.shown_sharer == Some(peer) {
                        self.emit_share_sound(peer);
                    }
                }
                Some(ControlMessage::Uplink {
                    bps,
                    basis,
                    relayed,
                    turn,
                }) => {
                    self.peer_turn
                        .insert(peer, turn.iter().filter_map(|t| t.parse().ok()).collect());
                    self.peer_uplinks.insert(
                        peer,
                        Uplink {
                            bps,
                            basis,
                            relayed,
                        },
                    );
                    self.replan();
                }
                Some(ControlMessage::Relay {
                    epoch,
                    forwarder,
                    via,
                    short,
                }) => self.on_remote_plan(peer, epoch, forwarder, via, short),
                Some(ControlMessage::KeyFrame) => self.on_keyframe_request(peer),
                Some(ControlMessage::ProbeRequest) => self.on_probe_request(peer),
                Some(ControlMessage::ProbeStart { bytes }) => self.on_probe_start(peer, bytes),
                Some(ControlMessage::ProbeResult { bps }) => self.on_probe_result(peer, bps),
                Some(ControlMessage::ShareLowered { height }) => {
                    // 화면을 보여 주고 있는 친구가 보낸 것만 따른다.
                    if self.shown_sharer == Some(peer) {
                        self.emit(CallEvent::RemoteShareLowered {
                            name: self.name(&peer),
                            height,
                        });
                    }
                }
                Some(ControlMessage::Camera { on }) => self.on_remote_camera(peer, on),
                Some(ControlMessage::CameraWant { height }) => self.on_camera_want(peer, height),
                Some(ControlMessage::Forwarding { epoch, refused }) => {
                    self.on_forwarding_ack(peer, epoch, refused)
                }
                Some(ControlMessage::Kick { key }) => self.on_kick(peer, &key),
                Some(ControlMessage::Bye) => self.on_bye(peer),
                Some(ControlMessage::Key { index, key }) => {
                    if let Err(e) = self.keys.set_peer_key(&peer.to_string(), index, &key) {
                        log::warn!("{} 의 미디어 키를 버림: {e:#}", peer.short());
                    }
                }
                None => log::debug!("알 수 없는 제어 메시지 무시 ({} 바이트)", data.len()),
            },
            PcEvent::DataChannelOpen => self.emit(CallEvent::ChatReady {
                name: self.name(&peer),
            }),
            PcEvent::Message(data) if !self.allow_message(&peer) => {
                log::debug!(
                    "{} 채팅이 너무 잦아 버림 ({} 바이트)",
                    peer.short(),
                    data.len()
                );
            }
            PcEvent::Message(data) => {
                if data.len() > MAX_CHAT_BYTES {
                    log::warn!("너무 긴 채팅 메시지를 버림 ({} 바이트)", data.len());
                    return;
                }
                self.emit(CallEvent::Chat {
                    name: self.name(&peer),
                    text: String::from_utf8_lossy(&data).into_owned(),
                });
            }
            PcEvent::Track {
                track,
                share,
                camera,
            } => match track {
                MediaStreamTrack::Audio(audio) => {
                    if share {
                        audio.set_volume(self.share_volume.into());
                        if let Some(s) = self.sessions.get_mut(&peer) {
                            s.share_audio = Some(audio.clone());
                        }
                    }
                    if let EngineAudio::Synthetic(_) = &self.audio {
                        let stream = NativeAudioStream::new(
                            audio,
                            AUDIO_SAMPLE_RATE as i32,
                            AUDIO_CHANNELS as i32,
                        );
                        let name = self.name(&peer);
                        let Some(life) = self.sessions.get(&peer).map(|s| s.alive.life()) else {
                            return;
                        };
                        let audio = RemoteAudio { stream, life };
                        self.emit(if share {
                            CallEvent::RemoteShareAudio { name, audio }
                        } else {
                            CallEvent::RemoteAudio { name, audio }
                        });
                    }
                    // 장치 모드에서는 libwebrtc가 받은 소리를 섞어서 바로 스피커로 내보낸다.
                }
                MediaStreamTrack::Video(video) if camera => {
                    self.on_remote_camera_track(peer, video)
                }
                MediaStreamTrack::Video(video) => {
                    if !remote_video_sent {
                        let Some(s) = self.sessions.get_mut(&peer) else {
                            return;
                        };
                        s.remote_video_sent = true;
                        let life = s.alive.life();
                        self.emit(CallEvent::RemoteVideo {
                            name: self.name(&peer),
                            video: RemoteVideo::new(video, life),
                        });
                    }
                }
            },
        }
    }

    /// 열린 채팅 채널 모두에 보낸다.
    fn send_text(&self, text: &str) {
        if text.len() > MAX_CHAT_BYTES {
            self.emit(CallEvent::Warning(format!(
                "메시지가 너무 김 (최대 {MAX_CHAT_BYTES} 바이트)"
            )));
            return;
        }
        let open: Vec<&DataChannel> = self
            .sessions
            .values()
            .filter_map(|s| s.data_channel.as_ref())
            .filter(|dc| dc.state() == DataChannelState::Open)
            .collect();
        if open.is_empty() {
            self.emit(CallEvent::Warning("아직 연결되지 않아 보낼 수 없음".into()));
            return;
        }
        for dc in open {
            if let Err(e) = dc.send(text.as_bytes(), false) {
                self.emit(CallEvent::Warning(format!("메시지 보내기 실패: {e:?}")));
            }
        }
    }

    /// 한 친구와의 연결을 닫는다. 이후 그 연결의 콜백은 세대 번호가 없어 무시된다.
    fn teardown(&mut self, peer: &PublicKey) {
        if self.sessions.contains_key(peer) {
            self.on_sharer_gone(*peer);
        }
        if let Some(s) = self.sessions.remove(peer) {
            // 내 키를 받았을 수 있는 사람이 나갔으니 새 키로 바꾼다.
            // 상대의 제안이나 응답을 받기 전이면 이어진 적이 없다.
            if s.connected || s.remote_session.is_some() {
                self.rekey = true;
            }
            self.keys.forget(&peer.to_string());
            self.peer_uplinks.remove(peer);
            self.peer_turn.remove(peer);
            self.turn.stop(peer);
            self.remote_share_sound.remove(peer);
            self.remote_plans.remove(peer);
            self.remote_camera.remove(peer);
            if let Some(dc) = &s.data_channel {
                dc.close();
            }
            if let Some(dc) = &s.control_channel {
                dc.close();
            }
            if let Some(dc) = &s.probe_channel {
                dc.close();
            }
            if self.probing.is_some_and(|(p, _)| p == *peer) {
                self.probing = None;
            }
            s.pc.close();
            // 보는 사람이 줄었으니 남은 사람에게 나눌 몫이 는다.
            self.apply_camera_params_all();
            // 포워더가 나갔으면 바로 다음 사람에게 넘긴다.
            self.replan();
            self.settle_share();
        }
    }

    /// 연결마다 업로드 숫자를 읽어 내 업로드를 다시 재고, 바뀌었으면 알린다.
    async fn measure_uplink(&mut self) {
        self.lift_start_floor();
        let links: Vec<(PublicKey, PeerConnection)> = self
            .sessions
            .values()
            .filter(|s| s.connected)
            .map(|s| (s.peer, s.pc.clone()))
            .collect();
        let mut samples = Vec::with_capacity(links.len());
        for (peer, pc) in links {
            let Ok(raw) = pc.get_stats().await else {
                continue;
            };
            let mut route = None;
            let max = self.share_max_bitrate();
            if let Some(s) = self.sessions.get_mut(&peer) {
                s.pulse.read(Instant::now(), heard(&raw));
                let cap = if s.relayed {
                    max.min(TURN_MAX_BITRATE_BPS)
                } else {
                    max
                } as f64;
                if let Some(sample) = crate::quality::link_sample(
                    &raw,
                    s.camera_mid.as_deref(),
                    &mut s.uplink_history,
                    cap,
                ) {
                    route = Some(sample.relayed).filter(|r| *r != s.relayed);
                    samples.push(sample);
                }
            }
            if let Some(relayed) = route {
                self.on_route_changed(peer, relayed);
            }
        }
        self.judge_links(Instant::now()).await;
        let turn: Vec<PublicKey> = {
            let mut t: Vec<PublicKey> = self
                .sessions
                .values()
                .filter(|s| s.relayed)
                .map(|s| s.peer)
                .collect();
            t.sort();
            t
        };
        if turn != self.announced_turn {
            self.announced_uplink = None;
        }
        // 화면을 보내는 연결 중 하나라도 대역폭이 모자라면 그때부터 잰다.
        let limited = self.sharing && samples.iter().any(|s| s.video_limited);
        let now = Instant::now();
        let since = limited_since(limited, self.limited_since, now);
        match (self.limited_since, since) {
            (None, Some(_)) => log::info!("대역폭 때문에 화면 공유 화질을 낮추기 시작함"),
            (Some(t), None) => log::info!(
                "대역폭 때문에 낮춘 화면 공유 화질이 돌아옴 ({:.0}초 동안 낮춤)",
                now.duration_since(t).as_secs_f64()
            ),
            _ => {}
        }
        self.limited_since = since;
        self.uplink.update(now, &samples);
        if let Some(up) = self.uplink.current(now) {
            let due = match &self.announced_uplink {
                None => true,
                Some((old, at)) => {
                    crate::relay::worth_announcing(Some(old), &up)
                        || now.duration_since(*at) >= UPLINK_REFRESH
                }
            };
            if due && !self.sessions.is_empty() {
                self.announced_turn = turn.clone();
                let msg = uplink_message(&up, &turn);
                for peer in self.sessions.keys() {
                    self.send_control(peer, &msg);
                }
                self.announced_uplink = Some((up, now));
            }
        }
        self.replan();
    }

    /// 이 친구와 TURN으로 이어졌거나, 직접으로 되돌아옴. 화면과 카메라의 크기를 다시 정한다.
    fn on_route_changed(&mut self, peer: PublicKey, relayed: bool) {
        if let Some(s) = self.sessions.get_mut(&peer) {
            s.relayed = relayed;
        }
        self.drop_stale_ladders();
        self.apply_video_params(&peer);
        self.apply_camera_params_all();
    }

    /// 내가 공유 중이면 포워딩 계획을 다시 본다. 바뀌면 모두에게 알린다.
    fn replan(&mut self) {
        if !self.sharing {
            return;
        }
        let now = Instant::now();
        let Some(me) = self.uplink.current(now) else {
            return;
        };
        let warm = self
            .share_started
            .is_some_and(|t| now.duration_since(t) >= PLAN_WARMUP);
        if me.basis == crate::relay::UplinkBasis::Rough && !warm {
            return;
        }
        let viewers: Vec<Viewer<PublicKey>> = self
            .sessions
            .values()
            .filter(|s| s.connected)
            .map(|s| Viewer {
                key: s.peer,
                uplink: self.peer_uplinks.get(&s.peer).copied(),
                can_forward: !self.turn.has(&s.peer)
                    && !s.away
                    && s.unsteady_until.is_none_or(|until| now >= until),
                turn_to_sharer: s.relayed,
                turn_peers: self.peer_turn.get(&s.peer).cloned().unwrap_or_default(),
            })
            .collect();
        if viewers.is_empty() {
            return;
        }
        let need = self.share_max_bitrate();
        let cameras: u64 = self.sessions.keys().map(|p| self.camera_bps(p)).sum();
        // 업로드를 직접 정하지 않았으면, 실제로 대역폭이 모자라 화질을 낮추는 것이 몇 초 이어질 때만
        // 업로드가 모자라다고 본다. 혼잡 제어의 추정값은 보내는 양을 따라 올라가서, 넉넉한 회선에서도
        // 시청자 수만큼 넉넉하게 나오지 않기 때문이다. 한 번 그래서 포워딩을 쓰면 이번 공유 동안은 이어 간다.
        let evidence = self
            .limited_since
            .is_some_and(|t| now.duration_since(t) >= LIMITED_FOR);
        let me_bps =
            if me.basis == crate::relay::UplinkBasis::Set || evidence || self.capacity_forward {
                me.bps.saturating_sub(cameras)
            } else {
                u64::MAX
            };
        self.maybe_probe(me_bps, need, &viewers);
        let previous = self
            .planner
            .current()
            .and_then(|(_, p)| p.forwarder().copied());
        let Some((epoch, plan)) = self.planner.update(now, me_bps, need, &viewers) else {
            return;
        };
        self.capacity_forward = me_bps != u64::MAX && plan.forwarder().is_some();
        self.on_plan_adopted(previous, &plan);
        let (forwarder, via, short) = match &plan {
            RelayPlan::Direct => (None, vec![], false),
            RelayPlan::Forward {
                forwarder,
                via,
                short,
            } => (Some(*forwarder), via.clone(), *short),
        };
        log::info!(
            "포워딩 계획 {epoch}: {} (내 업로드 {})",
            match &forwarder {
                Some(f) => format!("{}가 {}명에게 대신 보냄", f.short(), via.len()),
                None => "모두에게 직접".into(),
            },
            me.line()
        );
        let msg = ControlMessage::Relay {
            epoch,
            forwarder: forwarder.map(|f| f.to_string()),
            via: via.iter().map(|v| v.to_string()).collect(),
            short,
        };
        for peer in self.sessions.keys() {
            self.send_control(peer, &msg);
        }
        self.emit(CallEvent::RelayPlan {
            sharer: "나".into(),
            me_sharing: true,
            forwarder: forwarder.map(|f| self.who(&f)),
            via: via.iter().map(|v| self.who(v)).collect(),
            me_forwarding: false,
            short,
        });
    }

    /// 공유 중인 친구가 보낸 포워딩 계획. 공유 중이 아니거나 옛 번호면 버린다.
    fn on_remote_plan(
        &mut self,
        peer: PublicKey,
        epoch: u64,
        forwarder: Option<String>,
        via: Vec<String>,
        short: bool,
    ) {
        if !self.turn.has(&peer) {
            log::debug!("{} 공유 중이 아닌데 포워딩 계획을 보내 무시", peer.short());
            return;
        }
        if self.remote_plans.get(&peer).is_some_and(|e| *e >= epoch) {
            return;
        }
        let parse = |s: &str| s.parse::<PublicKey>().ok();
        let forwarder = match forwarder.as_deref().map(parse) {
            None => None,
            Some(Some(k)) => Some(k),
            Some(None) => {
                log::debug!("포워딩 계획의 키가 깨져 무시");
                return;
            }
        };
        let via: Vec<PublicKey> = via.iter().filter_map(|v| parse(v)).collect();
        self.remote_plans.insert(peer, epoch);
        self.follow_remote_plan(peer, epoch, forwarder, via.clone());
        self.emit(CallEvent::RelayPlan {
            sharer: self.name(&peer),
            me_sharing: false,
            forwarder: forwarder.map(|f| self.who(&f)),
            via: via.iter().map(|v| self.who(v)).collect(),
            me_forwarding: forwarder == Some(self.me),
            short,
        });
    }

    /// 나와 친구들의 업로드 (나 먼저).
    fn uplinks(&self) -> Vec<PeerUplink> {
        let mut out: Vec<PeerUplink> = self
            .sessions
            .keys()
            .map(|p| PeerUplink {
                name: self.name(p),
                me: false,
                uplink: self.peer_uplinks.get(p).copied(),
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out.insert(
            0,
            PeerUplink {
                name: "나".into(),
                me: true,
                uplink: self.uplink.current(Instant::now()),
            },
        );
        out
    }

    fn teardown_all(&mut self) {
        self.closing = true;
        let peers: Vec<PublicKey> = self.sessions.keys().copied().collect();
        for peer in peers {
            self.teardown(&peer);
        }
        // 모든 연결을 닫은 뒤에 버린다.
        self.retired.clear();
    }
}

fn uplink_message(up: &Uplink, turn: &[PublicKey]) -> ControlMessage {
    ControlMessage::Uplink {
        bps: up.bps,
        basis: up.basis,
        relayed: up.relayed,
        turn: turn.iter().map(|t| t.to_string()).collect(),
    }
}

/// STUN/TURN 서버 목록에 TURN 주소가 하나라도 있는지.
fn has_turn_server(servers: &[IceServerConfig]) -> bool {
    servers
        .iter()
        .flat_map(|s| &s.urls)
        .any(|u| u.starts_with("turn:") || u.starts_with("turns:"))
}

/// ICE 후보 줄이 TURN 중계 후보인지 (`... typ relay ...`).
fn is_relay_candidate(candidate: &str) -> bool {
    let mut words = candidate.split_whitespace();
    while let Some(w) = words.next() {
        if w == "typ" {
            return words.next() == Some("relay");
        }
    }
    false
}

/// 친구 한 명이 보내는 채팅·제어 메시지의 속도 제한 (토큰 통).
#[derive(Debug)]
struct Inbox {
    tokens: f64,
    last: Instant,
    dropped: u64,
}

impl Inbox {
    /// 초당 메시지 수
    const RATE: f64 = 20.0;
    /// 한 번에 몰려도 되는 수
    const BURST: f64 = 40.0;
    /// 이만큼 버리면 한 번 경고한다
    const WARN_AFTER: u64 = 20;

    fn new() -> Self {
        Self {
            tokens: Self::BURST,
            last: Instant::now(),
            dropped: 0,
        }
    }

    fn allow(&mut self, now: Instant) -> bool {
        let gained = now.saturating_duration_since(self.last).as_secs_f64() * Self::RATE;
        self.tokens = (self.tokens + gained).min(Self::BURST);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            self.dropped += 1;
            false
        }
    }
}

async fn add_candidate(pc: &PeerConnection, mid: &str, mline_index: i32, candidate: &str) {
    match IceCandidate::parse(mid, mline_index, candidate) {
        Ok(c) => {
            if let Err(e) = pc.add_ice_candidate(c).await {
                log::debug!("ICE 후보 추가 실패: {e:?}");
            }
        }
        Err(e) => log::debug!("ICE 후보 해석 실패: {e:?}"),
    }
}

#[cfg(test)]
mod tests;
