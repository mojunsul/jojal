//! 내 카메라: 켜고, 720p 안으로 줄이고, 미리 보기와 통화에 나눠 준다.
//!
//! 카메라를 켜면 처음에는 미리 보기([`Camera::open`]의 `preview`)에만 그린다. 통화에 이어 주어야
//! ([`crate::call::CallHandle::start_camera`]) 친구에게 나간다. 켜 둔 카메라를 그대로 이어 주므로
//! 미리 보던 모습이 끊기지 않는다. [`Camera`]를 버리면 카메라가 꺼진다.
//!
//! 운영체제에서 카메라를 읽는 일은 `jojal-camera` 크레이트가 한다.

pub mod plan;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use jojal_camera::{list as list_cameras, CameraInfo, Problem as CameraProblem};
use jojal_camera::{CameraStream, Frame, Wanted};
use libwebrtc::native::yuv_helper;
use libwebrtc::video_frame::{I420Buffer, VideoBuffer, VideoFrame, VideoRotation};
use libwebrtc::video_source::native::NativeVideoSource;

use crate::capture::{fit_within, now_us};
use crate::video::FacePattern;

/// 카메라로 보내는 가장 큰 크기.
pub const MAX_SIZE: (u32, u32) = (1280, 720);
/// 1초에 보내는 장 수.
pub const FPS: u32 = 30;

/// 어느 카메라를 켤지.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CameraTarget {
    /// 진짜 카메라 ([`CameraInfo::id`]). `None`이면 기본 카메라.
    Device(Option<String>),
    /// 진짜 카메라 대신 쓰는 시험 영상 (자동 시험, 성능 재기)
    Pattern { width: u32, height: u32, person: u8 },
}

type Preview = Box<dyn FnMut(I420Buffer) + Send>;
type Stopped = Box<dyn FnOnce(CameraProblem) + Send>;

/// 찍힌 장면이 가는 곳.
struct Sinks {
    preview: Preview,
    call: Option<NativeVideoSource>,
    stopped: Option<Stopped>,
}

struct Shared {
    sinks: Mutex<Sinks>,
    frames: AtomicU64,
    /// 마지막으로 찍은 크기 (가로 << 32 | 세로)
    size: AtomicU64,
}

impl Shared {
    fn sinks(&self) -> MutexGuard<'_, Sinks> {
        self.sinks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 장면 하나를 나눠 준다.
    fn picture(&self, buffer: I420Buffer) {
        let (w, h) = (buffer.width(), buffer.height());
        self.size
            .store((w as u64) << 32 | h as u64, Ordering::Relaxed);
        self.frames.fetch_add(1, Ordering::Relaxed);
        let mut sinks = self.sinks();
        let buffer = match &sinks.call {
            Some(source) => {
                let frame = VideoFrame {
                    rotation: VideoRotation::VideoRotation0,
                    timestamp_us: now_us(),
                    frame_metadata: None,
                    buffer,
                };
                source.capture_frame(&frame);
                frame.buffer
            }
            None => buffer,
        };
        (sinks.preview)(buffer);
    }

    /// 카메라가 스스로 멈췄다. 처음 까닭만 알린다.
    fn stopped(&self, problem: CameraProblem) {
        // 알림을 받는 쪽이 카메라를 버릴 수 있으니 잠금을 놓고 부른다.
        let tell = self.sinks().stopped.take();
        if let Some(tell) = tell {
            tell(problem);
        }
    }
}

enum Running {
    Device(#[allow(dead_code)] CameraStream),
    Pattern(Arc<AtomicBool>, Option<JoinHandle<()>>),
}

/// 켜져 있는 내 카메라. 버리면 꺼진다.
pub struct Camera {
    shared: Arc<Shared>,
    running: Running,
}

impl std::fmt::Debug for Camera {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Camera")
            .field("size", &self.size())
            .finish()
    }
}

impl Camera {
    /// 카메라를 켜고 첫 장면이 나올 때까지 기다린다. 장면은 `preview`로만 간다.
    ///
    /// Mac에서 처음 켤 때는 사람이 허용 창에 답할 때까지 기다리므로 UI 스레드가 아닌 곳에서 부른다.
    /// `on_stopped`는 켜진 뒤에 카메라가 스스로 멈췄을 때(뽑힘 등) 한 번 불린다.
    pub fn open(
        target: CameraTarget,
        preview: impl FnMut(I420Buffer) + Send + 'static,
        on_stopped: impl FnOnce(CameraProblem) + Send + 'static,
    ) -> Result<Self, CameraProblem> {
        let shared = Arc::new(Shared {
            sinks: Mutex::new(Sinks {
                preview: Box::new(preview),
                call: None,
                stopped: Some(Box::new(on_stopped)),
            }),
            frames: AtomicU64::new(0),
            size: AtomicU64::new(0),
        });
        let running = match target {
            CameraTarget::Device(id) => {
                let wanted = Wanted {
                    id,
                    width: MAX_SIZE.0,
                    height: MAX_SIZE.1,
                    fps: FPS,
                };
                let (pictures, stopped) = (shared.clone(), shared.clone());
                let mut pace = Pace::new(FPS);
                Running::Device(CameraStream::start(
                    wanted,
                    Box::new(move |frame| {
                        if pace.take(Instant::now()) {
                            pictures.picture(convert(&frame));
                        }
                    }),
                    Box::new(move |problem| stopped.stopped(problem)),
                )?)
            }
            CameraTarget::Pattern {
                width,
                height,
                person,
            } => {
                let (w, h) = fit_within(width, height, MAX_SIZE);
                let mut face = FacePattern::new(w, h, FPS, person);
                shared.picture(face.next_frame());
                let stop = Arc::new(AtomicBool::new(false));
                let (pictures, stopping) = (shared.clone(), stop.clone());
                let thread = std::thread::Builder::new()
                    .name("jojal-camera-pattern".into())
                    .spawn(move || {
                        let step = Duration::from_secs(1) / FPS;
                        let mut next = Instant::now() + step;
                        while !stopping.load(Ordering::Acquire) {
                            std::thread::sleep(next.saturating_duration_since(Instant::now()));
                            // 밀렸으면 몰아서 내지 않고 지금부터 다시 센다.
                            next = (next + step).max(Instant::now());
                            pictures.picture(face.next_frame());
                        }
                    })
                    .map_err(|e| CameraProblem::Other(e.to_string()))?;
                Running::Pattern(stop, Some(thread))
            }
        };
        Ok(Self { shared, running })
    }

    /// 찍은 크기 (가로, 세로). 720p를 넘지 않는다.
    pub fn size(&self) -> (u32, u32) {
        let v = self.shared.size.load(Ordering::Relaxed);
        ((v >> 32) as u32, v as u32)
    }

    /// 지금까지 찍은 장 수.
    pub fn frames(&self) -> u64 {
        self.shared.frames.load(Ordering::Relaxed)
    }

    /// 찍은 장면을 통화로도 보낸다. 멈췄을 때의 알림도 통화가 받는다.
    pub(crate) fn send_to(
        &self,
        source: NativeVideoSource,
        on_stopped: impl FnOnce(CameraProblem) + Send + 'static,
    ) {
        let mut sinks = self.shared.sinks();
        sinks.call = Some(source);
        sinks.stopped = Some(Box::new(on_stopped));
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        if let Running::Pattern(stop, thread) = &mut self.running {
            stop.store(true, Ordering::Release);
            if let Some(thread) = thread.take() {
                let _ = thread.join();
            }
        }
    }
}

/// 거울처럼 좌우를 뒤집은 그림. 내 모습은 나에게만 이렇게 보인다. `most`보다 높으면 먼저 줄인다.
pub fn mirrored(picture: &mut I420Buffer, most: u32) -> I420Buffer {
    let (w, h) = (picture.width(), picture.height());
    let (fw, fh) = fit_within(w, h, (u32::MAX / 2, most));
    let small;
    let from: &I420Buffer = if (fw, fh) == (w, h) {
        picture
    } else {
        small = picture.scale(fw as i32, fh as i32);
        &small
    };
    let mut out = I420Buffer::new(fw, fh);
    let (sy, su, sv) = from.strides();
    let (ty, tu, tv) = out.strides();
    let (y, u, v) = from.data();
    let (oy, ou, ov) = out.data_mut();
    let half = (fw.div_ceil(2) as usize, fh.div_ceil(2) as usize);
    for (from, step, to, line, (w, h)) in [
        (y, sy, oy, ty, (fw as usize, fh as usize)),
        (u, su, ou, tu, half),
        (v, sv, ov, tv, half),
    ] {
        for row in 0..h {
            let from = &from[row * step as usize..][..w];
            let to = &mut to[row * line as usize..][..w];
            for (a, b) in to.iter_mut().zip(from.iter().rev()) {
                *a = *b;
            }
        }
    }
    out
}

/// 찍힌 장면을 고르게 솎는다. 1초에 60장을 내는 카메라에서 30장만 쓴다.
struct Pace {
    interval: Duration,
    last: Option<Instant>,
}

impl Pace {
    fn new(fps: u32) -> Self {
        Self {
            interval: Duration::from_secs(1) / fps,
            last: None,
        }
    }

    /// 이 장을 쓸지. 간격이 조금 들쭉날쭉한 것은 봐준다.
    fn take(&mut self, now: Instant) -> bool {
        let early = self.interval * 4 / 5;
        if self.last.is_some_and(|last| now - last < early) {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// NV12 장면을 720p 안으로 줄인 I420으로 바꾼다.
fn convert(frame: &Frame<'_>) -> I420Buffer {
    let (w, h) = (frame.width, frame.height);
    let mut out = I420Buffer::new(w, h);
    let (sy, su, sv) = out.strides();
    let (y, u, v) = out.data_mut();
    yuv_helper::nv12_to_i420(
        frame.y,
        frame.stride_y,
        frame.uv,
        frame.stride_uv,
        y,
        sy,
        u,
        su,
        v,
        sv,
        w as i32,
        h as i32,
    );
    let (fw, fh) = fit_within(w, h, MAX_SIZE);
    if (fw, fh) == (w, h) {
        out
    } else {
        out.scale(fw as i32, fh as i32)
    }
}

#[cfg(test)]
mod tests;
