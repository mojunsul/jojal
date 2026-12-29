//! 영상 프레임을 화면으로 보내기.
//!
//! 프레임을 만드는 쪽(시험 영상 스레드나 되돌려 받기 태스크)은 [`Picture`]를 [`FrameSlot`]에
//! 넣기만 한다. UI 스레드는 가장 최근 프레임 하나만 가져가서 그린다. UI가 바빠 늦어지면
//! 오래된 프레임은 버린다. 그래야 밀린 프레임이 쌓여 지연이 늘지 않는다.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use jojal_core::video::{loopback, TestPattern};
use slint::Weak;

use crate::gpu_video::{self, Picture, Place};
use crate::stats::{FrameMeta, VideoStats};
use crate::AppWindow;

/// 화면에 보낼 프레임이 기다리는 자리 (한 칸).
pub struct FrameSlot {
    place: Place,
    pending: Mutex<Option<(Picture, FrameMeta)>>,
    scheduled: AtomicBool,
    /// 다음 프레임을 색을 바꾸지 않고 넘겨도 되는지 (화면 스레드가 알려 준다)
    gpu: AtomicBool,
    stats: Arc<VideoStats>,
    window: Weak<AppWindow>,
}

impl FrameSlot {
    pub fn new(window: Weak<AppWindow>, place: Place, stats: Arc<VideoStats>) -> Arc<Self> {
        Arc::new(Self {
            place,
            pending: Mutex::new(None),
            scheduled: AtomicBool::new(false),
            gpu: AtomicBool::new(false),
            stats,
            window,
        })
    }

    /// 지금 GPU에서 색을 바꾸고 있는지.
    pub fn uses_gpu(&self) -> bool {
        self.gpu.load(Ordering::Acquire)
    }

    /// 새 프레임을 넣는다. UI가 아직 가져가지 않은 프레임이 있으면 버리고 바꾼다.
    pub fn submit(self: &Arc<Self>, picture: impl Into<Picture>, meta: FrameMeta) {
        self.stats.on_produced(&meta);
        let replaced = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace((picture.into(), meta))
            .is_some();
        if replaced {
            self.stats.on_dropped();
        }
        // UI 스레드에 "가져가라"는 일을 한 번만 걸어 둔다.
        if !self.scheduled.swap(true, Ordering::AcqRel) {
            let slot = self.clone();
            let _ = self.window.upgrade_in_event_loop(move |w| {
                slot.scheduled.store(false, Ordering::Release);
                let taken = slot
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some((picture, meta)) = taken {
                    let gpu = gpu_video::show(&w, slot.place, picture);
                    slot.gpu.store(gpu, Ordering::Release);
                    slot.stats.on_shown(meta);
                }
            });
        }
    }
}

/// 어떤 영상을 보여줄지.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Source {
    /// 시험 영상을 만들어 바로 화면에 (UI 표시 성능만)
    Synthetic,
    /// 시험 영상을 이 컴퓨터 안에서 압축해 보내고 받아 풀어서 화면에 (3단계 받는 쪽과 같은 길)
    Loopback,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Synthetic => "시험 영상",
            Source::Loopback => "압축했다가 풀어서 그리기",
        }
    }

    pub fn from_index(i: i32) -> Self {
        if i == 1 {
            Source::Loopback
        } else {
            Source::Synthetic
        }
    }
}

/// 영상 시험 설정.
#[derive(Debug, Clone, Copy)]
pub struct VideoConfig {
    pub source: Source,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// 돌고 있는 영상 시험. 버리면 멈춘다.
pub enum VideoRunner {
    Synthetic {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    },
    Loopback {
        task: tokio::task::JoinHandle<()>,
    },
}

impl Drop for VideoRunner {
    fn drop(&mut self) {
        match self {
            VideoRunner::Synthetic { stop, thread } => {
                stop.store(true, Ordering::Release);
                if let Some(t) = thread.take() {
                    let _ = t.join();
                }
            }
            VideoRunner::Loopback { task } => task.abort(),
        }
    }
}

/// 영상 시험을 시작한다. 실패(되돌려 받기 연결 실패 등)는 `on_error`로 알린다.
pub fn start(
    config: VideoConfig,
    slot: Arc<FrameSlot>,
    rt: &tokio::runtime::Handle,
    on_error: impl FnOnce(String) + Send + 'static,
) -> VideoRunner {
    match config.source {
        Source::Synthetic => {
            let stop = Arc::new(AtomicBool::new(false));
            let flag = stop.clone();
            let thread = std::thread::Builder::new()
                .name("jojal-test-video".into())
                .spawn(move || run_synthetic(config, slot, flag))
                .expect("시험 영상 스레드 시작");
            VideoRunner::Synthetic {
                stop,
                thread: Some(thread),
            }
        }
        Source::Loopback => {
            let task = rt.spawn(async move {
                if let Err(e) = run_loopback(config, slot).await {
                    on_error(format!("{e:#}"));
                }
            });
            VideoRunner::Loopback { task }
        }
    }
}

/// 정해진 fps로 시험 영상을 만들어 화면에 넣는다.
fn run_synthetic(config: VideoConfig, slot: Arc<FrameSlot>, stop: Arc<AtomicBool>) {
    let mut pattern = TestPattern::new(config.width, config.height);
    let interval = Duration::from_secs_f64(1.0 / config.fps.max(1) as f64);
    let mut next = Instant::now();
    let mut id = 0u64;
    while !stop.load(Ordering::Acquire) {
        let captured_at = Instant::now();
        let frame = pattern.next_frame();
        let made_at = Instant::now();
        let picture = Picture::new(Box::new(frame), slot.uses_gpu());
        let meta = FrameMeta {
            id,
            captured_at,
            convert: made_at.elapsed(),
            width: config.width,
            height: config.height,
        };
        id += 1;
        slot.submit(picture, meta);

        next += interval;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > interval * 4 {
            // 많이 밀렸으면 따라잡으려 몰아서 만들지 않고 지금부터 다시 센다.
            next = now;
        }
    }
}

/// 되돌려 받기: 압축해서 보내고, 받아서 푼 프레임을 화면에 넣는다.
async fn run_loopback(config: VideoConfig, slot: Arc<FrameSlot>) -> anyhow::Result<()> {
    let mut lb = loopback::start(loopback::LoopbackConfig {
        width: config.width,
        height: config.height,
        fps: config.fps,
        ..Default::default()
    })
    .await?;
    let mut id = 0u64;
    while let Some(frame) = lb.next_frame().await {
        let decoded_at = Instant::now();
        let (w, h) = (frame.buffer.width(), frame.buffer.height());
        let picture = Picture::new(frame.buffer, slot.uses_gpu());
        let convert = decoded_at.elapsed();
        // 화면에 찍힌 번호로 보낸 시각을 찾는다. 못 찾으면 받은 시각으로 둔다.
        let counter = match &picture {
            Picture::Rgba(rgba) => TestPattern::read_counter(rgba.as_bytes(), w, h),
            Picture::Yuv(yuv) => TestPattern::read_counter_i420(yuv.i420()),
        };
        let captured_at = counter.and_then(|c| lb.sent_at(c)).unwrap_or(decoded_at);
        slot.submit(
            picture,
            FrameMeta {
                id,
                captured_at,
                convert,
                width: w,
                height: h,
            },
        );
        id += 1;
    }
    anyhow::bail!("시험 영상이 끊겼어요")
}

#[cfg(test)]
mod tests {
    use slint::{ComponentHandle, SharedPixelBuffer};

    use super::*;
    use crate::testing::{on_ui, pump, runtime, wait_until, window};

    fn meta(id: u64) -> FrameMeta {
        FrameMeta {
            id,
            captured_at: Instant::now(),
            convert: Duration::ZERO,
            width: 64,
            height: 64,
        }
    }

    #[test]
    fn combo_box_numbers_match_the_sources() {
        assert_eq!(Source::from_index(0), Source::Synthetic);
        assert_eq!(Source::from_index(1), Source::Loopback);
        assert_eq!(Source::from_index(-1), Source::Synthetic);
        assert_ne!(Source::Synthetic.label(), Source::Loopback.label());
        assert!(Source::Loopback.label().contains("압축했다가"));
    }

    #[test]
    fn a_late_screen_skips_old_frames_and_counts_them() {
        on_ui(|| {
            let w = window();
            let stats = Arc::new(VideoStats::new());
            let slot = FrameSlot::new(w.as_weak(), Place::Test, stats.clone());
            for (id, width) in [(0, 2), (1, 4), (2, 6)] {
                slot.submit(SharedPixelBuffer::new(width, 2), meta(id));
            }
            pump();
            assert_eq!(w.get_video_frame().size().width, 6);
            let s = stats.summary(30);
            assert_eq!((s.produced, s.dropped, s.presented), (3, 2, 1));
            slot.submit(SharedPixelBuffer::new(8, 2), meta(3));
            pump();
            assert_eq!(w.get_video_frame().size().width, 8);
            assert_eq!(stats.summary(30).dropped, 2);
        });
    }

    fn play(source: Source) {
        on_ui(move || {
            let (w, rt) = (window(), runtime());
            let stats = Arc::new(VideoStats::new());
            let slot = FrameSlot::new(w.as_weak(), Place::Test, stats.clone());
            let config = VideoConfig {
                source,
                width: 640,
                height: 360,
                fps: 30,
            };
            let runner = start(config, slot, rt.handle(), |e| panic!("{e}"));
            wait_until("영상이 화면에 나옴", || {
                stats.summary(30).presented >= 3
            });
            let size = w.get_video_frame().size();
            assert_eq!((size.width, size.height), (640, 360));
            let pixels = w.get_video_frame().to_rgba8().unwrap();
            assert!(TestPattern::read_counter(pixels.as_bytes(), 640, 360).is_some());
            drop(runner);
            if source == Source::Synthetic {
                // 버리면 만드는 스레드가 끝날 때까지 기다리므로 더는 늘지 않는다
                let made = stats.summary(30).produced;
                std::thread::sleep(Duration::from_millis(100));
                assert_eq!(stats.summary(30).produced, made);
            }
        });
    }

    #[test]
    fn test_pattern_reaches_the_screen_until_dropped() {
        play(Source::Synthetic);
    }

    #[test]
    fn compressed_pattern_comes_back_to_the_screen() {
        play(Source::Loopback);
    }
}
