//! 통화 중 카메라.
//!
//! 화면 공유처럼 연결을 만들 때부터 카메라용 영상 자리를 하나 열어 두고, 켜면 찍은 장면을 넣기만 한다.
//! 연결을 다시 협상하지 않는다.
//!
//! 켰다고 바로 보내지는 않는다. 켠 사람이 [`ControlMessage::Camera`]로 알리면, 보는 사람이 자기 화면에
//! 그리는 크기를 [`ControlMessage::CameraWant`]로 부탁하고, 그때부터 그 크기로 보낸다. 얼마나 크게
//! 보낼지는 [`crate::camera::plan`]이 정한다. 카메라를 모르는 옛 앱은 부탁하지 않으므로 아무것도 가지
//! 않는다.

use std::sync::{Arc, Mutex, MutexGuard};

use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_source::VideoResolution;
use libwebrtc::video_track::RtcVideoTrack;

use super::*;
use crate::camera::plan::{first_bps, is_tight, sending, Link, Sending, DEFAULT_VIEW};
use crate::camera::{FPS, MAX_SIZE};
use crate::quality::{camera_codec, receiver_video_codecs, share_start_bitrate};

/// 카메라 트랙의 이름.
pub(crate) const CAMERA_TRACK: &str = "jojal-camera";
/// 카메라 트랙이 속한 스트림. 받는 쪽은 이 이름으로 화면과 구별한다 (받는 트랙의 이름은 libwebrtc가
/// 새로 짓는다).
pub(super) const STREAM: &str = "jojal-face";

/// 연결 하나에 정해 둔 카메라 크기 (보내지 않으면 `None`)와 그때 찍던 크기.
pub(super) type Applied = (Option<Sending>, (u32, u32));

/// 내 카메라. [`CallHandle`]과 통화 엔진이 함께 쓴다.
pub(super) struct LocalCamera {
    /// 연결마다 만드는 카메라 트랙이 장면을 받는 곳 (통화 내내 하나)
    source: NativeVideoSource,
    running: Mutex<Running>,
}

#[derive(Default)]
struct Running {
    camera: Option<Camera>,
    /// 몇 번째로 켠 카메라인지
    number: u64,
}

impl LocalCamera {
    /// tokio 런타임 안에서 불러야 한다 (`LocalShare::new`와 같은 까닭).
    pub(super) fn new() -> Arc<Self> {
        const IDLE: u32 = 16;
        let source = NativeVideoSource::new(
            VideoResolution {
                width: IDLE,
                height: IDLE,
            },
            false,
        );
        // 첫 장면이 올 때까지 libwebrtc가 검은 화면을 넣지 않게 한다 (`LocalShare::new` 참고).
        source.capture_frame(&VideoFrame {
            rotation: VideoRotation::VideoRotation0,
            timestamp_us: 0,
            frame_metadata: None,
            buffer: I420Buffer::new_black(IDLE, IDLE),
        });
        Arc::new(Self {
            source,
            running: Mutex::default(),
        })
    }

    fn running(&self) -> MutexGuard<'_, Running> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn is_on(&self) -> bool {
        self.running().camera.is_some()
    }

    /// 지금 찍는 크기. 꺼져 있으면 `None`.
    pub(super) fn size(&self) -> Option<(u32, u32)> {
        self.running().camera.as_ref().map(Camera::size)
    }

    /// 켜 둔 카메라를 통화에 잇는다. 스스로 멈추면 몇 번째로 켠 것인지와 함께 알린다.
    pub(super) fn start(
        &self,
        camera: Camera,
        on_stopped: impl FnOnce(u64, CameraProblem) + Send + 'static,
    ) {
        let mut running = self.running();
        running.number += 1;
        let number = running.number;
        camera.send_to(self.source.clone(), move |problem| {
            on_stopped(number, problem)
        });
        let before = running.camera.replace(camera);
        // 쓰던 카메라를 끄는 데는 시간이 걸릴 수 있어 잠금을 놓고 한다.
        drop(running);
        drop(before);
    }

    /// 카메라를 끈다. 켜져 있었으면 `true`.
    pub(super) fn stop(&self) -> bool {
        let camera = self.running().camera.take();
        camera.is_some()
    }

    /// `number`번째로 켠 카메라가 아직 쓰는 것이면 끈다.
    fn stop_if(&self, number: u64) -> bool {
        let mut running = self.running();
        let camera = if running.number == number {
            running.camera.take()
        } else {
            None
        };
        drop(running);
        camera.is_some()
    }
}

/// 제안에 카메라 자리(두 번째 영상)가 있는지. 옛 앱의 제안에는 화면 자리만 있다.
pub(super) fn offers_camera(sdp: &str) -> bool {
    sdp.lines().filter(|l| l.starts_with("m=video ")).count() >= 2
}

impl Engine {
    /// 카메라 영상 트랙을 연결에 붙인다. 화면과 소리 트랙 다음, 맨 뒤에 붙인다. 그래야 응답하는 쪽이
    /// 제안의 첫 영상 자리를 화면에, 두 번째 자리를 카메라에 쓴다.
    pub(super) fn add_camera_track(&mut self, peer: &PublicKey, pc: &PeerConnection) -> Result<()> {
        let track = self
            .factory
            .create_video_track(CAMERA_TRACK, self.camera.source.clone());
        let id = track.id();
        let sender = pc
            .add_track(MediaStreamTrack::Video(track), &[STREAM])
            .map_err(|e| anyhow!("카메라 트랙 추가 실패: {e:?}"))?;
        // 화면 자리와 같은 목록을 쓴다. 정하지 않으면 Mac에서 두 자리가 같은 번호를 다른 H.264
        // 수준(5.2와 3.1)으로 적어 libwebrtc가 번호가 겹친다고 한다. 보낼 코덱은 켤 때 고른다.
        let mut all = pc.transceivers().into_iter();
        let place = all.find(|t| t.sender().track().is_some_and(|t| t.id() == id));
        let codecs = receiver_video_codecs(&self.factory);
        if let Some(Err(e)) = place.map(|t| t.set_codec_preferences(codecs)) {
            log::warn!("카메라 코덱 목록 정하기 실패: {e:?}");
        }
        if let Some(s) = self.sessions.get_mut(peer) {
            s.camera_sender = Some(sender);
        }
        Ok(())
    }

    pub(super) fn on_camera_on(&mut self) {
        // 켜자마자 뽑혔거나 다시 껐으면 켠 적이 없는 것으로 친다.
        if !self.camera.is_on() {
            return;
        }
        self.camera_on = true;
        for peer in self.sessions.keys() {
            self.send_control(peer, &ControlMessage::Camera { on: true });
        }
        self.apply_camera_params_all();
    }

    pub(super) fn on_camera_off(&mut self, problem: Option<CameraProblem>) {
        if std::mem::replace(&mut self.camera_on, false) {
            for peer in self.sessions.keys() {
                self.send_control(peer, &ControlMessage::Camera { on: false });
            }
            self.apply_camera_params_all();
        }
        self.emit(CallEvent::CameraStopped { problem });
    }

    pub(super) fn on_camera_failed(&mut self, number: u64, problem: CameraProblem) {
        if self.camera.stop_if(number) {
            log::warn!("카메라가 멈춤: {problem}");
            self.on_camera_off(Some(problem));
        }
    }

    /// 친구가 카메라를 켜거나 끔.
    pub(super) fn on_remote_camera(&mut self, peer: PublicKey, on: bool) {
        let changed = if on {
            self.remote_camera.insert(peer)
        } else {
            self.remote_camera.remove(&peer)
        };
        if changed {
            self.emit(CallEvent::RemoteCamera {
                name: self.name(&peer),
                on,
            });
        }
        if on {
            let height = self.camera_view.get(&peer).copied();
            self.ask_camera(peer, height.unwrap_or(DEFAULT_VIEW));
        }
    }

    /// 내가 이 친구의 카메라를 그리는 크기가 정해짐.
    pub(super) fn on_camera_view(&mut self, peer: PublicKey, height: u32) {
        self.camera_view.insert(peer, height);
        let asked = self.sessions.get(&peer).and_then(|s| s.camera_asked);
        if self.remote_camera.contains(&peer) && asked != Some(height) {
            self.ask_camera(peer, height);
        }
    }

    fn ask_camera(&mut self, peer: PublicKey, height: u32) {
        if let Some(s) = self.sessions.get_mut(&peer) {
            s.camera_asked = Some(height);
        }
        self.send_control(&peer, &ControlMessage::CameraWant { height });
    }

    /// 친구가 내 카메라의 크기를 부탁함.
    pub(super) fn on_camera_want(&mut self, peer: PublicKey, height: u32) {
        if let Some(s) = self.sessions.get_mut(&peer) {
            s.camera_want = Some(height);
        }
        self.apply_camera_params_all();
    }

    pub(super) fn on_remote_camera_track(&mut self, peer: PublicKey, video: RtcVideoTrack) {
        let Some(s) = self.sessions.get_mut(&peer) else {
            return;
        };
        let life = s.alive.life();
        if !std::mem::replace(&mut s.remote_camera_sent, true) {
            self.emit(CallEvent::RemoteCameraVideo {
                name: self.name(&peer),
                video: RemoteVideo::new(video, life),
            });
        }
    }

    /// 화면을 공유하는 동안 잰 이 연결의 업로드 여유.
    pub(super) fn on_camera_room(&mut self, peer: PublicKey, room_bps: f64) {
        let Some(s) = self.sessions.get_mut(&peer) else {
            return;
        };
        let tight = is_tight(s.camera_tight, room_bps);
        if tight != s.camera_tight {
            s.camera_tight = tight;
            self.apply_camera_params_all();
        }
    }

    /// 모든 연결의 카메라 크기를 다시 정한다. 사정이 바뀔 때마다 부르고, 달라진 연결만 손댄다.
    pub(super) fn apply_camera_params_all(&mut self) {
        let size = self.camera.size().unwrap_or(MAX_SIZE);
        let viewers = self
            .sessions
            .values()
            .filter(|s| s.camera_sender.is_some() && s.camera_want.is_some_and(|want| want > 0))
            .count();
        let now = Instant::now();
        let uplink = self
            .uplink
            .current(now)
            .and_then(|u| (u.basis != crate::relay::UplinkBasis::Rough).then_some(u.bps));
        for s in self.sessions.values_mut() {
            let Some(sender) = &s.camera_sender else {
                continue;
            };
            let link = Link {
                want: s.camera_want.filter(|_| self.camera_on).unwrap_or(0),
                viewers,
                sharing: self.sharing,
                relayed: s.relayed,
                tight: s.camera_tight,
            };
            let wanted = (sending(link), size);
            if s.camera_sending == Some(wanted) {
                continue;
            }
            let max = |applied: Applied| applied.0.map_or(0, |s| s.max_bps);
            let before = s.camera_sending.map_or(0, max);
            // 소리만 오가던 연결은 혼잡 제어의 추정이 낮아 얼굴이 한참 흐리다. 화면 공유를 시작할 때처럼
            // 잠깐 바닥을 걸어 바로 또렷하게 시작한다. 공유 중에는 화면이 정한 대로 둔다.
            if max(wanted) > before && !self.sharing {
                let height = wanted.0.map_or(0, |s| s.height);
                let start = share_start_bitrate(
                    uplink,
                    viewers,
                    max(wanted),
                    None,
                    first_bps(height, viewers),
                )
                .min(max(wanted));
                #[cfg(test)]
                self.camera_starts.lock().unwrap().push((s.peer, start));
                if let Err(e) = s.pc.set_bitrate(BitrateSettings {
                    min_bitrate_bps: Some(start),
                    start_bitrate_bps: Some(start),
                    max_bitrate_bps: None,
                }) {
                    log::debug!("카메라 시작 비트레이트 설정 실패: {e:?}");
                }
                self.start_floor.begin(now);
            }
            let mut params = sender.parameters();
            let codec = camera_codec(&self.encoders, &params.codecs);
            let Some(enc) = params.encodings.first_mut() else {
                log::debug!("카메라 인코딩 자리가 아직 없음");
                continue;
            };
            enc.active = wanted.0.is_some();
            if let Some(Sending { height, max_bps }) = wanted.0 {
                enc.codec_payload_type = codec;
                enc.max_bitrate = Some(max_bps);
                enc.max_framerate = Some(FPS as f64);
                enc.scale_resolution_down_by = Some((size.1 as f64 / height as f64).max(1.0));
            }
            // 모자라면 크기를 줄여 움직임을 지킨다.
            params.set_degradation_preference(DegradationPreference::MaintainFramerate);
            match sender.set_parameters(params) {
                Ok(()) => s.camera_sending = Some(wanted),
                Err(e) => log::warn!("카메라 화질 설정 실패: {e:?}"),
            }
        }
    }

    /// 이 연결로 보내는 카메라의 가장 큰 비트레이트 (보내지 않으면 0).
    pub(super) fn camera_bps(&self, peer: &PublicKey) -> u64 {
        let sending = self.sessions.get(peer).and_then(|s| s.camera_sending);
        sending.and_then(|(s, _)| s).map_or(0, |s| s.max_bps)
    }
}
