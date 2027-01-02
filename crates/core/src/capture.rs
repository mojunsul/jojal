//! 화면 캡처.
//!
//! 화면 전체나 창 하나를 정해진 프레임 수(fps)로 찍어 I420 영상 프레임으로 넘긴다.
//! 실제 캡처는 libwebrtc의 데스크톱 캡처가 맡는다.
//!
//! - Mac: ScreenCaptureKit. 처음 쓸 때 "화면 기록" 권한을 물어본다.
//!   [`CaptureTarget::Picker`]를 쓰면 macOS가 직접 띄우는 창 고르기 화면이 나온다.
//! - Windows: Windows.Graphics.Capture (WGC). 안 되면 DirectX 화면 복제.
//! - Linux: X11 (Wayland에서는 PipeWire).
//!
//! 캡처 객체는 만든 스레드에서만 써야 해서, 캡처마다 전용 스레드 하나를 띄운다.
//! 그 스레드는 정해진 간격마다 한 장씩 찍고, 찍힌 화면(BGRA)을 I420으로 바꾸고,
//! 너무 크면(맥의 레티나 화면 등) 정한 최대 크기 안으로 줄여서 넘긴다.
//!
//! 실제 화면 대신 [`CaptureTarget::TestPattern`]을 고르면 움직이는 시험 영상을 같은 방식으로 넘긴다.
//! 화면이 없는 CI나 자동 테스트에서 화면 공유 전체 흐름을 확인할 때 쓴다.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use libwebrtc::desktop_capturer::{
    CaptureError, CaptureSource, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
    DesktopFrame,
};
use libwebrtc::native::yuv_helper;
use libwebrtc::video_frame::{I420Buffer, VideoBuffer};

use crate::shrink::shrink;
use crate::video::{MovingWindow, TestPattern};

/// 무엇을 찍을 수 있는 대상의 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceKind {
    /// 모니터 하나 전체
    Screen,
    /// 창 하나
    Window,
}

impl SourceKind {
    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Screen => "화면",
            SourceKind::Window => "창",
        }
    }

    fn to_libwebrtc(self) -> DesktopCaptureSourceType {
        match self {
            SourceKind::Screen => DesktopCaptureSourceType::Screen,
            SourceKind::Window => DesktopCaptureSourceType::Window,
        }
    }
}

/// 찍을 수 있는 화면이나 창 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInfo {
    pub kind: SourceKind,
    /// 운영체제가 준 번호. 프로그램을 다시 켜면 바뀔 수 있다.
    pub id: u64,
    /// 창 제목 (화면이면 비어 있거나 모니터 이름)
    pub title: String,
}

/// 무엇을 찍을지.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureTarget {
    /// 화면 하나. `None`이면 첫 번째 화면.
    Screen(Option<u64>),
    /// 창 하나. `None`이면 목록의 첫 번째 창.
    Window(Option<u64>),
    /// 운영체제가 띄우는 고르기 화면에서 사용자가 고른 화면이나 창 (macOS 14 이상).
    /// 다른 운영체제에서는 [`CaptureTarget::Window`]의 `None`과 같다.
    Picker,
    /// 실제 화면 대신 움직이는 시험 영상 (자동 테스트, CI용)
    TestPattern { width: u32, height: u32 },
    /// 바탕 화면 위에서 창을 계속 끄는 시험 영상. 화면이 크게 움직일 때를 잴 때 쓴다 (#199)
    MovingWindow { width: u32, height: u32 },
    /// 위와 같은 화면이 멈춰 있는 시험 영상. 멈춘 글자가 얼마나 또렷해지는지 잴 때 쓴다 (#220)
    StillWindow { width: u32, height: u32 },
}

impl CaptureTarget {
    /// 설명용 짧은 이름.
    pub fn label(&self) -> String {
        match self {
            CaptureTarget::Screen(None) => "화면".into(),
            CaptureTarget::Screen(Some(id)) => format!("화면 {id}"),
            CaptureTarget::Window(None) => "창".into(),
            CaptureTarget::Window(Some(id)) => format!("창 {id}"),
            CaptureTarget::Picker => "고르기 화면에서 고른 화면".into(),
            CaptureTarget::TestPattern { width, height } => format!("시험 영상 {width}×{height}"),
            CaptureTarget::MovingWindow { width, height } => {
                format!("창을 옮기는 시험 영상 {width}×{height}")
            }
            CaptureTarget::StillWindow { width, height } => {
                format!("멈춘 시험 영상 {width}×{height}")
            }
        }
    }
}

/// 캡처 설정.
#[derive(Debug, Clone)]
pub struct CaptureConfig {
    pub target: CaptureTarget,
    /// 1초에 찍을 장 수. 화면 공유 기본은 30.
    pub fps: u32,
    /// 이보다 크면 비율을 지키며 줄인다 (너비, 높이). 기본은 1920×1080.
    pub max_size: (u32, u32),
    /// 마우스 커서를 함께 찍을지
    pub include_cursor: bool,
    /// 컴퓨터 소리도 함께 보낼지 (시험 영상이면 시험음). 우리 앱 소리는 뺀다.
    /// 녹음하지 못하면 화면만 보내고 [`crate::call::CallEvent::Warning`]으로 알린다.
    pub audio: bool,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            target: CaptureTarget::Picker,
            fps: DEFAULT_FPS,
            max_size: (1920, 1080),
            include_cursor: true,
            audio: false,
        }
    }
}

/// 화면 공유 기본 프레임 수.
///
/// 움직이는 화면도 매끄럽게 보이도록 60을 기본으로 한다 (동균 님 결정). 1080p 60fps는 자동 비트레이트
/// 상한이 친구 한 명에 6Mbps로 30fps의 두 배이고, 업로드가 모자라면 포워딩이나 fps 낮추기로 맞춘다.
pub const DEFAULT_FPS: u32 = 60;
/// 고를 수 있는 프레임 수 범위.
pub const FPS_RANGE: std::ops::RangeInclusive<u32> = 1..=60;

/// 찍어서 I420으로 바꾼 화면 한 장.
pub struct CapturedFrame {
    pub buffer: I420Buffer,
    /// 찍은 시각 (마이크로초, 유닉스 시간). libwebrtc에 그대로 넘긴다.
    pub timestamp_us: i64,
}

/// 캡처 스레드가 알리는 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureEvent {
    /// 첫 화면을 찍음
    Started { width: u32, height: u32 },
    /// 화면 크기가 바뀜 (창 크기를 바꾸는 등)
    Resized { width: u32, height: u32 },
    /// 더는 찍을 수 없음 (창이 닫힘, 권한 없음 등). 캡처는 멈춘다.
    Failed(String),
}

/// 캡처 숫자 (스레드 사이에서 읽는다).
#[derive(Debug, Default)]
pub struct CaptureCounters {
    /// 넘긴 프레임 수
    pub frames: AtomicU64,
    /// 바뀐 게 없거나 잠깐 실패해서 건너뛴 횟수
    pub skipped: AtomicU64,
    /// BGRA → I420 변환과 줄이기에 쓴 시간 합 (마이크로초)
    pub convert_us: AtomicU64,
    /// 캡처 호출에 쓴 시간 합 (마이크로초)
    pub capture_us: AtomicU64,
}

/// 숫자를 한 번에 읽은 것.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CaptureSnapshot {
    pub frames: u64,
    pub skipped: u64,
    /// 프레임당 평균 변환 시간 (밀리초)
    pub convert_ms: f64,
    /// 프레임당 평균 캡처 시간 (밀리초)
    pub capture_ms: f64,
}

impl CaptureSnapshot {
    /// `prev`부터 `secs`초 동안 찍은 fps와 새 화면이 없던 횟수를 한 줄로.
    pub fn rate_line(&self, prev: &CaptureSnapshot, secs: f64) -> String {
        if secs <= 0.0 || self.frames < prev.frames || self.skipped < prev.skipped {
            return "찍기 재는 중".to_owned();
        }
        let fps = (self.frames - prev.frames) as f64 / secs;
        let skips = (self.skipped - prev.skipped) as f64 / secs;
        format!(
            "찍기 {fps:.0}fps, 새 화면 없음 {skips:.0}번/초, 한 장 찍기 {:.1}ms, 바꾸기 {:.1}ms",
            self.capture_ms, self.convert_ms
        )
    }
}

impl CaptureCounters {
    pub fn snapshot(&self) -> CaptureSnapshot {
        let frames = self.frames.load(Ordering::Relaxed);
        let per = |us: u64| {
            if frames == 0 {
                0.0
            } else {
                us as f64 / frames as f64 / 1000.0
            }
        };
        CaptureSnapshot {
            frames,
            skipped: self.skipped.load(Ordering::Relaxed),
            convert_ms: per(self.convert_us.load(Ordering::Relaxed)),
            capture_ms: per(self.capture_us.load(Ordering::Relaxed)),
        }
    }
}

/// 찍을 수 있는 화면이나 창 목록.
///
/// macOS에서는 고르기 화면을 쓰지 않는 설정으로 목록을 읽는다. 화면 기록 권한이 없으면
/// 빈 목록이 올 수 있다. 창 목록에는 제목이 빈 창(메뉴 막대 등)은 넣지 않는다.
pub fn list_sources(kind: SourceKind) -> Result<Vec<SourceInfo>> {
    let capturer = new_capturer(
        match kind {
            SourceKind::Screen => CapturerKind::Screen,
            SourceKind::Window => CapturerKind::Window,
        },
        false,
    )?;
    let list = capturer
        .get_source_list()
        .into_iter()
        .map(|s| SourceInfo {
            kind,
            id: s.id(),
            title: s.title(),
        })
        .filter(|s| can_show(kind, &s.title))
        .collect();
    Ok(list)
}

/// 제목이 빈 창은 메뉴 막대처럼 사용자가 고를 창이 아니다. 화면에는 제목이 없어도 된다.
fn can_show(kind: SourceKind, title: &str) -> bool {
    kind == SourceKind::Screen || !title.trim().is_empty()
}

/// 이 운영체제가 운영체제의 고르기 화면을 지원하는지.
pub fn has_system_picker() -> bool {
    cfg!(target_os = "macos")
}

/// 화면 목록 없이도 화면 전체를 찍을 수 있는지.
///
/// Mac의 ScreenCaptureKit 화면 캡처기는 고르기 화면을 쓰지 않으면 목록을 늘 비워 돌려주고,
/// 화면을 고르지 않고 시작하면 첫 번째 디스플레이를 찍는다.
pub fn can_capture_screen_without_list() -> bool {
    cfg!(target_os = "macos")
}

/// 목록에서 찍을 대상을 고른다. `Ok(None)`은 고르지 않고 시작한다는 뜻이다
/// (화면 전체를 원하는데 목록이 비었고, 운영체제가 목록 없이도 찍을 수 있을 때).
pub(crate) fn pick_source<S>(
    kind: SourceKind,
    wanted: Option<u64>,
    list: Vec<S>,
    id_of: impl Fn(&S) -> u64,
    title_of: impl Fn(&S) -> String,
    screen_without_list: bool,
) -> Result<Option<S>> {
    let empty = list.is_empty();
    let found = match wanted {
        Some(id) => list.into_iter().find(|s| id_of(s) == id),
        None => list.into_iter().find(|s| can_show(kind, &title_of(s))),
    };
    match (found, wanted) {
        (Some(s), _) => Ok(Some(s)),
        (None, Some(id)) => bail!(
            "{} {id}번을 찾을 수 없음 (`jojal sources`로 번호 확인)",
            kind.label()
        ),
        (None, None) if kind == SourceKind::Screen && empty && screen_without_list => Ok(None),
        (None, None) => bail!(
            "찍을 수 있는 {}이 없음 (Mac이면 화면 기록 권한을 확인해 주세요)",
            kind.label()
        ),
    }
}

/// 공유할 수 있는 대상 목록과, 목록을 읽다가 생긴 문제.
#[derive(Debug, Default)]
pub struct ShareTargets {
    /// (보여 줄 이름, 대상)
    pub items: Vec<(String, CaptureTarget)>,
    /// 못 읽은 목록과 이유
    pub problems: Vec<String>,
}

impl ShareTargets {
    /// 목록을 다 읽지 못했으면 이유와 할 일을 한 줄로.
    pub fn notice(&self) -> Option<String> {
        if self.problems.is_empty() {
            return None;
        }
        Some(format!(
            "{}. Mac이면 시스템 설정 > 개인정보 보호 및 보안 > 화면 및 시스템 오디오 기록에서 \
             화면 기록 권한을 확인하고 앱을 다시 열어 주세요.",
            self.problems.join(", ")
        ))
    }
}

/// 창과 화면 목록을 읽은 결과로 공유 대상 목록을 만든다.
///
/// 목록을 못 읽어도 항목을 말없이 빼지 않고 `problems`에 이유를 남긴다.
pub fn share_targets(
    picker: bool,
    windows: Result<Vec<SourceInfo>>,
    screens: Result<Vec<SourceInfo>>,
    screen_without_list: bool,
) -> ShareTargets {
    let mut t = ShareTargets::default();
    if picker {
        t.items
            .push(("창 고르기 (macOS)".to_owned(), CaptureTarget::Picker));
    }
    match windows {
        Ok(list) => {
            for w in list {
                t.items.push((
                    format!("창: {}", w.title),
                    CaptureTarget::Window(Some(w.id)),
                ));
            }
        }
        Err(e) => t.problems.push(format!("창 목록을 읽지 못함 ({e:#})")),
    }
    let whole = || ("화면 전체".to_owned(), CaptureTarget::Screen(None));
    match screens {
        Ok(list) if list.is_empty() => {
            if screen_without_list {
                t.items.push(whole());
            } else {
                t.problems
                    .push("화면 목록이 비어 있음 (찍을 수 있는 화면이 없음)".to_owned());
            }
        }
        Ok(list) => {
            let many = list.len() > 1;
            for (i, s) in list.into_iter().enumerate() {
                let label = if many {
                    format!("화면 {}", i + 1)
                } else {
                    "화면 전체".to_owned()
                };
                t.items.push((label, CaptureTarget::Screen(Some(s.id))));
            }
        }
        Err(e) => {
            // 시작할 때 다시 시도해 볼 수 있게 화면 전체는 남긴다 (실패하면 그때 이유가 나온다).
            t.items.push(whole());
            t.problems.push(format!("화면 목록을 읽지 못함 ({e:#})"));
        }
    }
    // 아무것도 읽지 못해도 창을 공유해 볼 수는 있다.
    if t.items.is_empty() {
        t.items
            .push(("첫 번째 창".to_owned(), CaptureTarget::Window(None)));
    }
    t.items.push((
        "시험 영상 1080p".to_owned(),
        CaptureTarget::TestPattern {
            width: 1920,
            height: 1080,
        },
    ));
    t
}

/// 캡처기가 더는 찍을 수 없다고 할 때 보여 줄 이유.
///
/// macOS 고르기 화면을 취소하면 ScreenCaptureKit이 첫 장 전에 영구 실패를 돌려준다.
pub(crate) fn stopped_reason(target: &CaptureTarget, got_a_frame: bool) -> String {
    if *target == CaptureTarget::Picker && !got_a_frame {
        "macOS 고르기 화면에서 고르지 않았어요".to_owned()
    } else {
        "화면을 더 찍을 수 없음 (창이 닫혔거나 권한이 없음)".to_owned()
    }
}

/// libwebrtc의 어느 캡처기로 찍을지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CapturerKind {
    /// 화면 캡처기 (Mac은 ScreenCaptureKit 스트림)
    Screen,
    /// 창 캡처기 (Mac은 창 그림을 한 장씩 떠 오는 옛 방식)
    Window,
    /// macOS 고르기 화면 + ScreenCaptureKit 스트림 (macOS 14 이상)
    SystemPicker,
}

/// 대상마다 쓸 캡처기. `system_picker`는 운영체제의 고르기 화면을 쓸 수 있는지.
///
/// Mac의 창 캡처기는 고르기 화면 옵션을 무시하므로, 고르기 화면은 Generic 캡처기로 만들어야 한다.
pub(crate) fn capturer_for(target: &CaptureTarget, system_picker: bool) -> Option<CapturerKind> {
    match target {
        CaptureTarget::Screen(_) => Some(CapturerKind::Screen),
        CaptureTarget::Window(_) => Some(CapturerKind::Window),
        CaptureTarget::Picker if system_picker => Some(CapturerKind::SystemPicker),
        CaptureTarget::Picker => Some(CapturerKind::Window),
        CaptureTarget::TestPattern { .. }
        | CaptureTarget::MovingWindow { .. }
        | CaptureTarget::StillWindow { .. } => None,
    }
}

fn new_capturer(kind: CapturerKind, cursor: bool) -> Result<DesktopCapturer> {
    let source_type = match kind {
        CapturerKind::Screen => SourceKind::Screen.to_libwebrtc(),
        CapturerKind::Window => SourceKind::Window.to_libwebrtc(),
        // Mac의 고르기 화면은 Generic 캡처기(ScreenCaptureKit)로만 만들어진다.
        #[cfg(target_os = "macos")]
        CapturerKind::SystemPicker => DesktopCaptureSourceType::Generic,
        #[cfg(not(target_os = "macos"))]
        CapturerKind::SystemPicker => SourceKind::Window.to_libwebrtc(),
    };
    let mut options = DesktopCapturerOptions::new(source_type);
    options.set_include_cursor(cursor);
    #[cfg(target_os = "macos")]
<<<<<<< HEAD
    if std::env::var_os("JOJAL_OLD").is_none() { jojal_sysaudio::capture_real_pixels(); }
=======
    jojal_sysaudio::capture_real_pixels();
>>>>>>> origin/main
    #[cfg(target_os = "macos")]
    options.set_sck_system_picker(kind == CapturerKind::SystemPicker);
    DesktopCapturer::new(options).ok_or_else(|| match kind {
        CapturerKind::SystemPicker => anyhow!(
            "macOS 고르기 화면을 열 수 없음 (macOS 14 이상에서 쓸 수 있어요. 화면 기록 권한도 확인해 주세요)"
        ),
        CapturerKind::Screen | CapturerKind::Window => {
            let label = if kind == CapturerKind::Screen {
                SourceKind::Screen.label()
            } else {
                SourceKind::Window.label()
            };
            anyhow!(
                "{label} 캡처를 시작할 수 없음 (Mac이면 시스템 설정 > 개인정보 보호 및 보안 > 화면 및 시스템 오디오 기록에서 권한을 켜 주세요)"
            )
        }
    })
}

/// 진행 중인 캡처. 버리거나 [`ScreenCapture::stop`]을 부르면 멈춘다.
pub struct ScreenCapture {
    stop: Arc<AtomicBool>,
    counters: Arc<CaptureCounters>,
    thread: Option<JoinHandle<()>>,
}

impl ScreenCapture {
    /// 캡처를 시작한다.
    ///
    /// - `on_frame`: 찍은 화면마다 캡처 스레드에서 불린다. 오래 걸리는 일을 하면 다음 캡처가 늦어진다.
    /// - `on_event`: 시작, 크기 바뀜, 실패를 알린다 (캡처 스레드에서 불림).
    ///
    /// 캡처 객체를 만들지 못하면(권한 없음, 없는 창 번호 등) 바로 오류를 돌려준다.
    pub fn start(
        config: CaptureConfig,
        on_frame: impl FnMut(CapturedFrame) + Send + 'static,
        on_event: impl FnMut(CaptureEvent) + Send + 'static,
    ) -> Result<Self> {
        if !FPS_RANGE.contains(&config.fps) {
            bail!(
                "프레임 수는 {}~{} 사이여야 함 (받은 값 {})",
                FPS_RANGE.start(),
                FPS_RANGE.end(),
                config.fps
            );
        }
        let (max_w, max_h) = config.max_size;
        if max_w < 64 || max_h < 64 {
            bail!("최대 크기가 너무 작음 ({max_w}×{max_h})");
        }
        let stop = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(CaptureCounters::default());

        // 캡처 객체는 스레드 안에서 만든다. 만들기 결과를 먼저 받아서 오류를 바로 돌려준다.
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
        let thread = {
            let stop = stop.clone();
            let counters = counters.clone();
            std::thread::Builder::new()
                .name("jojal-capture".into())
                .spawn(move || {
                    let mut worker = Worker {
                        config,
                        on_frame: Box::new(on_frame),
                        on_event: Box::new(on_event),
                        counters,
                        stop,
                        last_size: None,
                    };
                    worker.run(ready_tx);
                })
                .map_err(|e| anyhow!("캡처 스레드를 만들 수 없음: {e}"))?
        };
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop,
                counters,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow!("캡처 스레드가 갑자기 끝남"))
            }
        }
    }

    /// 지금까지의 숫자.
    pub fn counters(&self) -> CaptureSnapshot {
        self.counters.snapshot()
    }

    /// 캡처를 멈추고 스레드가 끝날 때까지 기다린다.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        self.shutdown();
    }
}

type FrameFn = Box<dyn FnMut(CapturedFrame) + Send>;
type EventFn = Box<dyn FnMut(CaptureEvent) + Send>;

struct Worker {
    config: CaptureConfig,
    on_frame: FrameFn,
    on_event: EventFn,
    counters: Arc<CaptureCounters>,
    stop: Arc<AtomicBool>,
    last_size: Option<(u32, u32)>,
}

/// libwebrtc 캡처 콜백이 넘긴 결과를 캡처 루프로 가져오는 칸.
///
/// 캡처된 화면(`DesktopFrame`)은 스레드를 넘길 수 없어서, 콜백 안에서 바로 I420으로 바꿔 담는다.
/// `Ok(None)`은 너무 작거나 데이터가 모자라 버린 화면이다.
type Mailbox = Arc<Mutex<Option<std::result::Result<Option<I420Buffer>, CaptureError>>>>;

impl Worker {
    fn run(&mut self, ready: std::sync::mpsc::Sender<Result<()>>) {
        match self.config.target.clone() {
            target @ (CaptureTarget::TestPattern { width, height }
            | CaptureTarget::MovingWindow { width, height }
            | CaptureTarget::StillWindow { width, height }) => {
                if width < 64 || height < 64 || width % 2 != 0 || height % 2 != 0 {
                    let _ = ready.send(Err(anyhow!(
                        "시험 영상 크기는 64 이상의 짝수여야 함 ({width}×{height})"
                    )));
                    return;
                }
                let _ = ready.send(Ok(()));
                self.run_pattern(&target, width, height);
            }
            target => {
                let (capturer, mailbox) = match self.open(&target) {
                    Ok(v) => {
                        let _ = ready.send(Ok(()));
                        v
                    }
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                self.run_desktop(capturer, mailbox);
            }
        }
    }

    fn open(&self, target: &CaptureTarget) -> Result<(DesktopCapturer, Mailbox)> {
        let cursor = self.config.include_cursor;
        let capturer_kind =
            capturer_for(target, has_system_picker()).expect("시험 영상은 따로 처리");
        let picker = capturer_kind == CapturerKind::SystemPicker;
        let (kind, wanted) = match target {
            CaptureTarget::Screen(id) => (SourceKind::Screen, *id),
            CaptureTarget::Window(id) => (SourceKind::Window, *id),
            _ => (SourceKind::Window, None),
        };
        let mut capturer = new_capturer(capturer_kind, cursor)?;
        let source: Option<CaptureSource> = if picker {
            None
        } else {
            pick_source(
                kind,
                wanted,
                capturer.get_source_list(),
                |s| s.id(),
                |s| s.title(),
                can_capture_screen_without_list(),
            )?
        };
        let mailbox: Mailbox = Arc::new(Mutex::new(None));
        let slot = mailbox.clone();
        let max_size = self.config.max_size;
        let counters = self.counters.clone();
        capturer.start_capture(source, move |result| {
            let converted = result.map(|frame| {
                let started = Instant::now();
                let buffer = convert_desktop_frame(&frame, max_size);
                counters
                    .convert_us
                    .fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                buffer
            });
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(converted);
        });
        Ok((capturer, mailbox))
    }

    fn run_desktop(&mut self, mut capturer: DesktopCapturer, mailbox: Mailbox) {
        let mut beat = Beat::new(self.config.fps, Instant::now(), now_us());
        // 고르기 화면을 쓰면 사용자가 고를 때까지 계속 "잠깐 실패"가 온다.
        // 그 밖의 경우 잠깐 실패가 이만큼 이어지면 멈춘 것으로 본다.
        let give_up_after = if matches!(self.config.target, CaptureTarget::Picker) {
            u32::MAX
        } else {
            self.config.fps * 10
        };
        let mut temporary_in_a_row = 0u32;
        while !self.stop.load(Ordering::Acquire) {
            let started = Instant::now();
            capturer.capture_frame();
            let taken = mailbox.lock().unwrap_or_else(|e| e.into_inner()).take();
            self.counters
                .capture_us
                .fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            match taken {
                Some(Ok(Some(buffer))) => {
                    temporary_in_a_row = 0;
                    self.deliver(buffer, beat.stamp_us());
                }
                Some(Ok(None)) => {
                    self.counters.skipped.fetch_add(1, Ordering::Relaxed);
                }
                Some(Err(CaptureError::Permanent)) => {
                    let reason = stopped_reason(&self.config.target, self.last_size.is_some());
                    (self.on_event)(CaptureEvent::Failed(reason));
                    return;
                }
                Some(Err(CaptureError::Temporary)) | None => {
                    // 바뀐 게 없어 새 화면이 없거나(정상), 잠깐 실패함.
                    self.counters.skipped.fetch_add(1, Ordering::Relaxed);
                    temporary_in_a_row = temporary_in_a_row.saturating_add(1);
                    if temporary_in_a_row >= give_up_after && self.last_size.is_none() {
                        (self.on_event)(CaptureEvent::Failed(
                            "화면을 찍지 못함 (Mac이면 화면 기록 권한을 확인해 주세요)".into(),
                        ));
                        return;
                    }
                }
            }
            if let Some(rest) = beat.next(Instant::now()) {
                std::thread::sleep(rest);
            }
        }
    }

    fn run_pattern(&mut self, target: &CaptureTarget, width: u32, height: u32) {
        let (width, height) = fit_within(width, height, self.config.max_size);
        let mut next_frame: Box<dyn FnMut() -> I420Buffer> = match target {
            CaptureTarget::MovingWindow { .. } => {
                let mut moving = MovingWindow::new(width, height, self.config.fps);
                Box::new(move || moving.next_frame())
            }
            CaptureTarget::StillWindow { .. } => {
                // 캡처기도 화면이 그대로면 같은 화면을 계속 준다.
                let still = MovingWindow::new(width, height, self.config.fps);
                Box::new(move || still.now())
            }
            _ => {
                let mut pattern = TestPattern::new(width, height);
                Box::new(move || pattern.next_frame())
            }
        };
        let mut shots = 0;
        let mut beat = Beat::new(self.config.fps, Instant::now(), now_us());
        while !self.stop.load(Ordering::Acquire) {
            let started = Instant::now();
            let buffer = next_frame();
            if matches!(target, CaptureTarget::MovingWindow { .. }) {
                std::thread::sleep(UNEVEN_CAPTURE[shots % UNEVEN_CAPTURE.len()]);
                shots += 1;
            }
            self.counters
                .convert_us
                .fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            self.deliver(buffer, beat.stamp_us());
            if let Some(rest) = beat.next(Instant::now()) {
                std::thread::sleep(rest);
            }
        }
    }

    fn deliver(&mut self, buffer: I420Buffer, timestamp_us: i64) {
        let size = (buffer.width(), buffer.height());
        match self.last_size {
            None => (self.on_event)(CaptureEvent::Started {
                width: size.0,
                height: size.1,
            }),
            Some(prev) if prev != size => (self.on_event)(CaptureEvent::Resized {
                width: size.0,
                height: size.1,
            }),
            _ => {}
        }
        self.last_size = Some(size);
        self.counters.frames.fetch_add(1, Ordering::Relaxed);
        (self.on_frame)(CapturedFrame {
            buffer,
            timestamp_us,
        });
    }
}

/// 화면을 찍는 박자. 1초를 `fps`로 나눈 간격으로 찍고, 장마다 그 박자의 시각을 적는다.
///
/// 찍기를 끝낸 때를 적으면 찍는 시간이 장마다 달라 간격이 들쭉날쭉해진다. libwebrtc의 VP9는
/// 화면 공유에서 앞 장과 간격의 85%보다 가까운 장을 버려서, 60fps가 40fps로 떨어졌다 (#199).
struct Beat {
    interval: Duration,
    started: Instant,
    started_us: i64,
    at: Instant,
}

impl Beat {
    /// `now`와 `now_us`는 같은 때를 두 시계로 읽은 값.
    fn new(fps: u32, now: Instant, now_us: i64) -> Self {
        Self {
            interval: Duration::from_nanos(1_000_000_000 / fps as u64),
            started: now,
            started_us: now_us,
            at: now,
        }
    }

    /// 지금 박자의 시각 (유닉스 시간, 마이크로초).
    fn stamp_us(&self) -> i64 {
        self.started_us + self.at.duration_since(self.started).as_micros() as i64
    }

    /// 다음 박자로 넘어가고, 그때까지 쉴 시간을 준다.
    /// 이미 밀렸으면 따라잡으려 하지 않고 지금부터 다시 센다.
    fn next(&mut self, now: Instant) -> Option<Duration> {
        self.at += self.interval;
        if self.at > now {
            return Some(self.at - now);
        }
        self.at = now;
        None
    }
}

/// 창을 옮기는 시험 화면에서 한 장을 찍는 데 더 걸리는 시간. 진짜 화면은 찍는 시간이 장마다 다르다.
const UNEVEN_CAPTURE: [Duration; 6] = [
    Duration::from_millis(0),
    Duration::from_millis(9),
    Duration::from_millis(3),
    Duration::from_millis(8),
    Duration::from_millis(1),
    Duration::from_millis(7),
];

fn convert_desktop_frame(frame: &DesktopFrame, max_size: (u32, u32)) -> Option<I420Buffer> {
    let (w, h) = (frame.width(), frame.height());
    if w < 2 || h < 2 {
        return None;
    }
    bgra_to_i420_fit(frame.data(), frame.stride(), w as u32, h as u32, max_size)
}

pub(crate) fn now_us() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

/// `width`×`height`를 비율을 지키며 `max` 안에 들어가게 줄인 크기 (짝수로 맞춤, 키우지는 않음).
pub fn fit_within(width: u32, height: u32, max: (u32, u32)) -> (u32, u32) {
    let (mw, mh) = max;
    let (w, h) = if width <= mw && height <= mh {
        (width, height)
    } else {
        let scale = (mw as f64 / width as f64).min(mh as f64 / height as f64);
        (
            ((width as f64 * scale).round() as u32).max(2),
            ((height as f64 * scale).round() as u32).max(2),
        )
    };
    // I420은 2×2마다 색 정보가 하나라 짝수가 편하다.
    ((w & !1).max(2), (h & !1).max(2))
}

/// BGRA(메모리 순서 B, G, R, A) 화면을 I420으로 바꾸고, `max`보다 크면 줄인다.
///
/// 크기가 홀수면 마지막 한 줄/한 칸은 버린다. 데이터가 모자라면 `None`.
pub fn bgra_to_i420_fit(
    data: &[u8],
    stride: u32,
    width: u32,
    height: u32,
    max: (u32, u32),
) -> Option<I420Buffer> {
    let (w, h) = (width & !1, height & !1);
    if w < 2 || h < 2 || (stride as usize) < w as usize * 4 {
        return None;
    }
    let needed = stride as usize * h as usize;
    if data.len() < needed {
        return None;
    }
    let mut full = I420Buffer::new(w, h);
    {
        let (sy, su, sv) = full.strides();
        let (y, u, v) = full.data_mut();
        // libyuv 이름의 "ARGB"는 32비트 값 기준이라 메모리에는 B, G, R, A 순서로 놓인다.
        yuv_helper::argb_to_i420(
            &data[..needed],
            stride,
            y,
            sy,
            u,
            su,
            v,
            sv,
            w as i32,
            h as i32,
        );
    }
    let (fw, fh) = fit_within(w, h, max);
    if (fw, fh) == (w, h) {
        Some(full)
    } else {
<<<<<<< HEAD
        if std::env::var_os("JOJAL_OLD").is_some() { return Some(full.scale(fw as i32, fh as i32)); }
=======
>>>>>>> origin/main
        Some(shrink(&full, (fw, fh)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{rgba_len, write_rgba};
    use std::sync::mpsc;

    #[test]
    fn a_cancelled_picker_says_so() {
        // 고르기 화면에서 아무것도 고르지 않고 닫으면 그렇게 알려 준다.
        assert_eq!(
            stopped_reason(&CaptureTarget::Picker, false),
            "macOS 고르기 화면에서 고르지 않았어요"
        );
        // 찍다가 멈추면 (창을 닫음, 권한을 끔) 예전처럼 알려 준다.
        let closed = "화면을 더 찍을 수 없음 (창이 닫혔거나 권한이 없음)";
        assert_eq!(stopped_reason(&CaptureTarget::Picker, true), closed);
        assert_eq!(
            stopped_reason(&CaptureTarget::Window(Some(1)), false),
            closed
        );
        assert_eq!(stopped_reason(&CaptureTarget::Screen(None), true), closed);
    }

    #[test]
    fn each_target_gets_the_right_capturer() {
        use CapturerKind::*;
        // Mac(macOS 고르기 화면이 있음): 고르기는 ScreenCaptureKit 고르기 화면을 쓰는 Generic 캡처기.
        assert_eq!(
            capturer_for(&CaptureTarget::Picker, true),
            Some(SystemPicker)
        );
        // 고르기 화면이 없는 운영체제에서는 첫 번째 창을 찍는 창 캡처기.
        assert_eq!(capturer_for(&CaptureTarget::Picker, false), Some(Window));
        for picker in [true, false] {
            assert_eq!(
                capturer_for(&CaptureTarget::Screen(None), picker),
                Some(Screen)
            );
            assert_eq!(
                capturer_for(&CaptureTarget::Screen(Some(3)), picker),
                Some(Screen)
            );
            assert_eq!(
                capturer_for(&CaptureTarget::Window(Some(7)), picker),
                Some(Window)
            );
            assert_eq!(
                capturer_for(&CaptureTarget::Window(None), picker),
                Some(Window)
            );
            let pattern = CaptureTarget::TestPattern {
                width: 64,
                height: 64,
            };
            assert_eq!(
                capturer_for(&pattern, picker),
                None,
                "시험 영상은 캡처기가 없음"
            );
        }
    }

    fn src(kind: SourceKind, id: u64, title: &str) -> SourceInfo {
        SourceInfo {
            kind,
            id,
            title: title.into(),
        }
    }

    fn pick(
        kind: SourceKind,
        wanted: Option<u64>,
        list: Vec<SourceInfo>,
        without_list: bool,
    ) -> Result<Option<SourceInfo>> {
        pick_source(
            kind,
            wanted,
            list,
            |s| s.id,
            |s| s.title.clone(),
            without_list,
        )
    }

    #[test]
    fn whole_screen_starts_without_a_list_where_the_os_allows_it() {
        // Mac(ScreenCaptureKit)은 화면 목록을 비워 주지만 고르지 않고 시작하면 첫 화면을 찍는다.
        let got = pick(SourceKind::Screen, None, vec![], true).expect("Mac이면 시작해야 함");
        assert_eq!(got, None, "고르지 않고 시작");
        // 다른 운영체제에서 목록이 비면 이유를 담아 실패한다.
        let err = pick(SourceKind::Screen, None, vec![], false).unwrap_err();
        assert!(
            err.to_string().contains("찍을 수 있는 화면이 없음"),
            "{err}"
        );
        // 창은 목록 없이 시작하지 않는다.
        assert!(pick(SourceKind::Window, None, vec![], true).is_err());
    }

    #[test]
    fn chosen_or_first_source_is_picked_and_missing_numbers_fail() {
        let screens = vec![
            src(SourceKind::Screen, 7, ""),
            src(SourceKind::Screen, 9, ""),
        ];
        let got = pick(SourceKind::Screen, Some(9), screens.clone(), true).unwrap();
        assert_eq!(got.map(|s| s.id), Some(9));
        let got = pick(SourceKind::Screen, None, screens.clone(), false).unwrap();
        assert_eq!(got.map(|s| s.id), Some(7));
        // 번호를 지정했는데 없으면 목록 없이 찍지 않고 실패한다.
        let err = pick(SourceKind::Screen, Some(3), screens, true).unwrap_err();
        assert!(err.to_string().contains("3번을 찾을 수 없음"), "{err}");
        // 제목 없는 창은 건너뛴다.
        let windows = vec![
            src(SourceKind::Window, 1, " "),
            src(SourceKind::Window, 2, "메모"),
        ];
        let got = pick(SourceKind::Window, None, windows, false).unwrap();
        assert_eq!(got.map(|s| s.id), Some(2));
    }

    fn labels(t: &ShareTargets) -> Vec<&str> {
        t.items.iter().map(|(l, _)| l.as_str()).collect()
    }

    #[test]
    fn whole_screen_stays_in_the_list_when_the_screen_list_is_empty_on_mac() {
        let windows = Ok(vec![src(SourceKind::Window, 5, "Chrome")]);
        let t = share_targets(true, windows, Ok(vec![]), true);
        assert_eq!(
            labels(&t),
            [
                "창 고르기 (macOS)",
                "창: Chrome",
                "화면 전체",
                "시험 영상 1080p"
            ]
        );
        assert!(t
            .items
            .contains(&("화면 전체".into(), CaptureTarget::Screen(None))));
        assert_eq!(t.notice(), None, "Mac에서 화면 목록이 빈 것은 정상");
    }

    #[test]
    fn screens_are_listed_by_number_when_there_are_several() {
        let one = share_targets(
            false,
            Ok(vec![]),
            Ok(vec![src(SourceKind::Screen, 4, "")]),
            false,
        );
        assert!(one
            .items
            .contains(&("화면 전체".into(), CaptureTarget::Screen(Some(4)))));
        let two = share_targets(
            false,
            Ok(vec![]),
            Ok(vec![
                src(SourceKind::Screen, 4, ""),
                src(SourceKind::Screen, 6, ""),
            ]),
            false,
        );
        assert!(two
            .items
            .contains(&("화면 1".into(), CaptureTarget::Screen(Some(4)))));
        assert!(two
            .items
            .contains(&("화면 2".into(), CaptureTarget::Screen(Some(6)))));
        // 아무것도 없을 때만 첫 번째 창을 넣는다 (예전처럼). 화면이 있으면 넣지 않는다.
        assert!(!labels(&one).contains(&"첫 번째 창"));
        let none = share_targets(false, Ok(vec![]), Ok(vec![]), false);
        assert_eq!(
            none.items[0],
            ("첫 번째 창".into(), CaptureTarget::Window(None))
        );
    }

    #[test]
    fn unreadable_lists_keep_entries_and_say_why() {
        let t = share_targets(
            true,
            Err(anyhow!("창 캡처를 시작할 수 없음")),
            Err(anyhow!("화면 캡처를 시작할 수 없음")),
            true,
        );
        // 화면 전체는 말없이 사라지지 않는다.
        assert!(t
            .items
            .contains(&("화면 전체".into(), CaptureTarget::Screen(None))));
        assert!(t
            .items
            .contains(&("창 고르기 (macOS)".into(), CaptureTarget::Picker)));
        let notice = t.notice().expect("못 읽은 이유를 보여 줘야 함");
        assert!(notice.contains("창 목록"), "{notice}");
        assert!(notice.contains("화면 목록"), "{notice}");
        assert!(notice.contains("화면 기록 권한"), "{notice}");
        // 다른 운영체제에서 화면 목록이 비면 그것도 알려 준다.
        let t = share_targets(
            false,
            Ok(vec![src(SourceKind::Window, 1, "a")]),
            Ok(vec![]),
            false,
        );
        assert!(t.notice().expect("이유").contains("화면 목록"));
    }

    #[test]
    fn default_share_fps_is_60() {
        assert_eq!(DEFAULT_FPS, 60);
        assert_eq!(CaptureConfig::default().fps, 60);
        assert!(FPS_RANGE.contains(&DEFAULT_FPS));
    }

    #[test]
    fn capture_rate_line_shows_captured_fps_and_skips() {
        let prev = CaptureSnapshot {
            frames: 100,
            skipped: 10,
            ..Default::default()
        };
        let now = CaptureSnapshot {
            frames: 196,
            skipped: 34,
            capture_ms: 18.4,
            convert_ms: 2.0,
        };
        // 한 장 찍는 데 든 시간도 보여 준다 (60fps면 16.7ms 안이어야 함).
        assert_eq!(
            now.rate_line(&prev, 2.0),
            "찍기 48fps, 새 화면 없음 12번/초, 한 장 찍기 18.4ms, 바꾸기 2.0ms"
        );
        // 0초나 거꾸로 간 숫자(공유를 다시 켬)는 지금 값만으로 보여 주지 않는다.
        assert_eq!(now.rate_line(&prev, 0.0), "찍기 재는 중");
        assert_eq!(prev.rate_line(&now, 2.0), "찍기 재는 중");
    }

    #[test]
    fn fit_keeps_aspect_and_even_sizes() {
        assert_eq!(fit_within(1920, 1080, (1920, 1080)), (1920, 1080));
        assert_eq!(fit_within(1280, 720, (1920, 1080)), (1280, 720));
        // 맥북 에어 레티나 (2880×1864) → 1080 높이에 맞춤
        assert_eq!(fit_within(2880, 1864, (1920, 1080)), (1668, 1080));
        // 4K
        assert_eq!(fit_within(3840, 2160, (1920, 1080)), (1920, 1080));
        // 세로로 긴 창
        assert_eq!(fit_within(1000, 3000, (1920, 1080)), (360, 1080));
        // 홀수는 짝수로
        assert_eq!(fit_within(801, 601, (1920, 1080)), (800, 600));
    }

    /// 한 가지 색으로 칠한 BGRA 이미지
    fn solid_bgra(w: u32, h: u32, stride: u32, bgra: [u8; 4]) -> Vec<u8> {
        let mut data = vec![0u8; stride as usize * h as usize];
        for row in 0..h as usize {
            for col in 0..w as usize {
                let i = row * stride as usize + col * 4;
                data[i..i + 4].copy_from_slice(&bgra);
            }
        }
        data
    }

    fn center_rgba(buf: &I420Buffer) -> [u8; 4] {
        let (w, h) = (buf.width(), buf.height());
        let mut rgba = vec![0u8; rgba_len(w, h)];
        write_rgba(buf, &mut rgba);
        let i = ((h / 2) as usize * w as usize + (w / 2) as usize) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    #[test]
    fn bgra_colors_survive_conversion() {
        // 빨강 (B=0, G=0, R=255)
        let data = solid_bgra(64, 48, 64 * 4 + 32, [0, 0, 255, 255]);
        let buf = bgra_to_i420_fit(&data, 64 * 4 + 32, 64, 48, (1920, 1080)).unwrap();
        assert_eq!((buf.width(), buf.height()), (64, 48));
        let [r, g, b, _] = center_rgba(&buf);
        assert!(r > 200 && g < 60 && b < 60, "빨강이어야 함: {r},{g},{b}");

        // 파랑
        let data = solid_bgra(64, 48, 64 * 4, [255, 0, 0, 255]);
        let buf = bgra_to_i420_fit(&data, 64 * 4, 64, 48, (1920, 1080)).unwrap();
        let [r, g, b, _] = center_rgba(&buf);
        assert!(b > 200 && r < 60 && g < 60, "파랑이어야 함: {r},{g},{b}");
    }

    #[test]
    fn big_frames_are_scaled_down() {
        let (w, h) = (2880, 1864);
        let data = solid_bgra(w, h, w * 4, [0, 255, 0, 255]);
        let buf = bgra_to_i420_fit(&data, w * 4, w, h, (1920, 1080)).unwrap();
        assert_eq!((buf.width(), buf.height()), (1668, 1080));
        let [r, g, b, _] = center_rgba(&buf);
        assert!(g > 200 && r < 60 && b < 60, "초록이어야 함: {r},{g},{b}");
    }

    #[test]
    fn odd_sizes_and_short_data_are_handled() {
        let data = solid_bgra(65, 49, 65 * 4, [10, 20, 30, 255]);
        let buf = bgra_to_i420_fit(&data, 65 * 4, 65, 49, (1920, 1080)).unwrap();
        assert_eq!((buf.width(), buf.height()), (64, 48));
        assert!(bgra_to_i420_fit(&data[..100], 65 * 4, 65, 49, (1920, 1080)).is_none());
        assert!(bgra_to_i420_fit(&data, 10, 65, 49, (1920, 1080)).is_none());
    }

    #[test]
    fn test_pattern_capture_delivers_frames_at_rate() {
        let (tx, rx) = mpsc::channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        let capture = ScreenCapture::start(
            CaptureConfig {
                target: CaptureTarget::TestPattern {
                    width: 1280,
                    height: 720,
                },
                fps: 30,
                max_size: (1920, 1080),
                include_cursor: false,
                audio: false,
            },
            move |f| {
                let _ = tx.send((f.buffer.width(), f.buffer.height()));
            },
            move |e| {
                let _ = ev_tx.send(e);
            },
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(2000));
        let counters = capture.counters();
        capture.stop();
        let sizes: Vec<_> = rx.try_iter().collect();
        // 30fps면 2초에 60장. CI 가상 머신(특히 Mac)은 디버그 빌드에서 느려 넉넉히 본다.
        assert!(
            (15..=70).contains(&sizes.len()),
            "2초에 60장 안팎이어야 함: {}",
            sizes.len()
        );
        assert!(sizes.iter().all(|s| *s == (1280, 720)));
        // 숫자를 읽은 뒤 멈추기 전에 한 장 더 올 수 있다.
        assert!(sizes.len() - counters.frames as usize <= 1);
        assert_eq!(
            ev_rx.try_recv().unwrap(),
            CaptureEvent::Started {
                width: 1280,
                height: 720
            }
        );
    }

    #[test]
    fn test_pattern_is_scaled_to_max_size() {
        let (tx, rx) = mpsc::channel();
        let capture = ScreenCapture::start(
            CaptureConfig {
                target: CaptureTarget::TestPattern {
                    width: 3840,
                    height: 2160,
                },
                fps: 10,
                max_size: (1280, 720),
                include_cursor: false,
                audio: false,
            },
            move |f| {
                let _ = tx.send((f.buffer.width(), f.buffer.height()));
            },
            |_| {},
        )
        .unwrap();
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        capture.stop();
        assert_eq!(first, (1280, 720));
    }

    #[test]
    fn bad_settings_are_rejected() {
        let config = |fps, target| CaptureConfig {
            target,
            fps,
            max_size: (1920, 1080),
            include_cursor: false,
            audio: false,
        };
        let pattern = CaptureTarget::TestPattern {
            width: 640,
            height: 360,
        };
        assert!(ScreenCapture::start(config(0, pattern.clone()), |_| {}, |_| {}).is_err());
        assert!(ScreenCapture::start(config(61, pattern), |_| {}, |_| {}).is_err());
        let odd = CaptureTarget::TestPattern {
            width: 641,
            height: 360,
        };
        assert!(ScreenCapture::start(config(30, odd), |_| {}, |_| {}).is_err());
    }

    /// 실제 화면 캡처. 화면(Linux는 DISPLAY)이 있을 때만 돈다.
    /// Linux CI에서는 Xvfb 안에서 돌려 X11 캡처 경로를 확인한다.
    #[test]
    fn real_screen_capture_when_display_available() {
        if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_none() {
            eprintln!("DISPLAY가 없어 실제 화면 캡처 시험을 건너뜀");
            return;
        }
        if std::env::var_os("JOJAL_SCREEN_TEST").is_none() {
            eprintln!("JOJAL_SCREEN_TEST가 없어 실제 화면 캡처 시험을 건너뜀");
            return;
        }
        let screens = list_sources(SourceKind::Screen).unwrap();
        println!("화면 목록: {screens:?}");
        assert!(!screens.is_empty(), "화면이 하나는 있어야 함");
        let (tx, rx) = mpsc::channel();
        let capture = ScreenCapture::start(
            CaptureConfig {
                target: CaptureTarget::Screen(None),
                fps: 15,
                max_size: (1920, 1080),
                include_cursor: false,
                audio: false,
            },
            move |f| {
                let _ = tx.send((f.buffer.width(), f.buffer.height()));
            },
            |e| println!("캡처 이벤트: {e:?}"),
        )
        .unwrap();
        let first = rx.recv_timeout(Duration::from_secs(5));
        let counters = capture.counters();
        capture.stop();
        let (w, h) = first.expect("5초 안에 화면 한 장은 찍혀야 함");
        println!("찍은 크기 {w}×{h}, {counters:?}");
        assert!(w >= 64 && h >= 64);
    }

    fn worker(events: mpsc::Sender<CaptureEvent>, frames: mpsc::Sender<CapturedFrame>) -> Worker {
        Worker {
            config: CaptureConfig::default(),
            on_frame: Box::new(move |f| frames.send(f).unwrap()),
            on_event: Box::new(move |e| events.send(e).unwrap()),
            counters: Arc::default(),
            stop: Arc::default(),
            last_size: None,
        }
    }

    #[test]
    fn frames_are_stamped_on_the_beat() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut beat = Beat::new(60, start, 5_000_000);
        assert_eq!(beat.stamp_us(), 5_000_000);
        // 찍고 넘기는 데 걸린 시간이 달라도 다음 장의 시각은 똑같은 간격으로 간다
        assert_eq!(
            beat.next(start + ms(2)),
            Some(Duration::from_nanos(14_666_666))
        );
        assert_eq!(beat.stamp_us(), 5_016_666);
        assert!(beat.next(start + ms(27)).is_some());
        assert_eq!(beat.stamp_us(), 5_033_333);
        // 한 박자를 넘겨 밀리면 쉬지 않고 지금부터 다시 센다
        assert_eq!(beat.next(start + ms(80)), None);
        assert_eq!(beat.stamp_us(), 5_080_000);
        assert_eq!(
            beat.next(start + ms(81)),
            Some(Duration::from_nanos(15_666_666))
        );
        assert_eq!(beat.stamp_us(), 5_096_666);
    }

    /// 찍는 시간이 장마다 달라도 시각은 박자를 따른다. 캡처를 끝낸 때를 적으면 간격이 들쭉날쭉해
    /// libwebrtc의 VP9가 앞 장과 가까운 장을 버린다 (#199).
    #[test]
    fn uneven_capture_keeps_even_stamps() {
        let (tx, rx) = mpsc::channel();
        let before = now_us();
        let capture = ScreenCapture::start(
            CaptureConfig {
                target: CaptureTarget::MovingWindow {
                    width: 320,
                    height: 180,
                },
                fps: 60,
                ..CaptureConfig::default()
            },
            move |f| {
                let _ = tx.send(f.timestamp_us);
            },
            |_| {},
        )
        .unwrap();
        let stamps: Vec<i64> = (0..40)
            .map(|_| rx.recv_timeout(Duration::from_secs(2)).unwrap())
            .collect();
        capture.stop();
        assert!(
            stamps[0] >= before && stamps[39] <= now_us(),
            "앞으로 올 시각이 아님"
        );
        let shortest = stamps.windows(2).map(|w| w[1] - w[0]).min().unwrap();
        assert!(shortest >= 16_600, "가장 짧은 간격 {shortest}µs");
    }

    #[test]
    fn size_changes_are_announced_once() {
        let (ev_tx, events) = mpsc::channel();
        let (frame_tx, frames) = mpsc::channel();
        let mut w = worker(ev_tx, frame_tx);
        let before = now_us();
        for (width, height) in [(64, 48), (64, 48), (64, 50), (66, 50), (66, 50)] {
            w.deliver(I420Buffer::new_black(width, height), before);
        }
        let (started, resized) = (
            |width, height| CaptureEvent::Started { width, height },
            |width, height| CaptureEvent::Resized { width, height },
        );
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [started(64, 48), resized(64, 50), resized(66, 50)]
        );
        let frames: Vec<_> = frames.try_iter().collect();
        assert_eq!(frames.len(), 5);
        assert_eq!(w.counters.snapshot().frames, 5);
        // 유닉스 시간 마이크로초: 2020년보다 뒤
        assert!(before > 1_577_836_800_000_000);
        assert!(frames.iter().all(|f| f.timestamp_us == before));
    }

    #[test]
    fn counters_are_averaged_per_frame() {
        let c = CaptureCounters::default();
        c.capture_us.store(500, Ordering::Relaxed);
        assert_eq!(
            c.snapshot(),
            CaptureSnapshot::default(),
            "0으로 나누지 않음"
        );
        c.frames.store(4, Ordering::Relaxed);
        c.skipped.store(3, Ordering::Relaxed);
        c.convert_us.store(10_000, Ordering::Relaxed);
        assert_eq!(
            c.snapshot(),
            CaptureSnapshot {
                frames: 4,
                skipped: 3,
                convert_ms: 2.5,
                capture_ms: 0.125,
            }
        );
    }

    #[test]
    fn targets_have_names_people_understand() {
        for (target, name) in [
            (CaptureTarget::Screen(None), "화면"),
            (CaptureTarget::Screen(Some(2)), "화면 2"),
            (CaptureTarget::Window(None), "창"),
            (CaptureTarget::Window(Some(7)), "창 7"),
            (CaptureTarget::Picker, "고르기 화면에서 고른 화면"),
            (
                CaptureTarget::TestPattern {
                    width: 64,
                    height: 48,
                },
                "시험 영상 64×48",
            ),
        ] {
            assert_eq!(target.label(), name);
        }
        assert_eq!(SourceKind::Screen.label(), "화면");
        assert_eq!(SourceKind::Window.label(), "창");
        assert!(matches!(
            SourceKind::Screen.to_libwebrtc(),
            DesktopCaptureSourceType::Screen
        ));
        assert!(matches!(
            SourceKind::Window.to_libwebrtc(),
            DesktopCaptureSourceType::Window
        ));
    }

    #[test]
    fn default_capture_is_what_we_promise() {
        let c = CaptureConfig::default();
        assert_eq!(c.target, CaptureTarget::Picker);
        assert_eq!((c.fps, c.max_size), (60, (1920, 1080)));
        assert!(c.include_cursor);
        assert_eq!(has_system_picker(), cfg!(target_os = "macos"));
    }

    #[test]
    fn tiny_sizes_stay_usable() {
        assert_eq!(fit_within(1, 1, (100, 100)), (2, 2));
        // 아주 납작한 창을 줄여도 0이 되지 않는다
        assert_eq!(fit_within(10_000, 3, (100, 100)), (100, 2));
        assert_eq!(fit_within(3, 10_000, (100, 100)), (2, 100));
        // 한쪽만 넘쳐도 줄인다
        assert_eq!(fit_within(200, 50, (100, 100)), (100, 24));
        assert_eq!(fit_within(50, 200, (100, 100)), (24, 100));
    }

    #[test]
    fn smallest_images_and_exact_lengths() {
        let one = [1u8; 4 * 2 * 4];
        assert!(bgra_to_i420_fit(&one, 8, 2, 2, (64, 64)).is_some());
        assert!(bgra_to_i420_fit(&one, 8, 1, 2, (64, 64)).is_none());
        assert!(bgra_to_i420_fit(&one, 8, 2, 1, (64, 64)).is_none());
        assert!(bgra_to_i420_fit(&one[..16], 8, 2, 2, (64, 64)).is_some());
        assert!(bgra_to_i420_fit(&one[..15], 8, 2, 2, (64, 64)).is_none());
        assert!(bgra_to_i420_fit(&one, 7, 2, 2, (64, 64)).is_none());
    }

    #[test]
    fn too_small_settings_are_rejected_at_the_limit() {
        let start = |max_size, width, height| {
            ScreenCapture::start(
                CaptureConfig {
                    target: CaptureTarget::TestPattern { width, height },
                    fps: 60,
                    max_size,
                    include_cursor: false,
                    audio: false,
                },
                |_| {},
                |_| {},
            )
            .map(ScreenCapture::stop)
        };
        start((64, 64), 64, 64).unwrap();
        for (max_size, width, height) in [
            ((63, 64), 64, 64),
            ((64, 63), 64, 64),
            ((64, 64), 62, 64),
            ((64, 64), 64, 62),
            ((64, 64), 65, 64),
            ((64, 64), 64, 65),
        ] {
            assert!(
                start(max_size, width, height).is_err(),
                "{max_size:?} {width}x{height}"
            );
        }
    }

    #[test]
    fn dropping_the_capture_stops_the_thread() {
        let (tx, rx) = mpsc::channel();
        let capture = ScreenCapture::start(
            CaptureConfig {
                target: CaptureTarget::TestPattern {
                    width: 64,
                    height: 64,
                },
                fps: 60,
                ..CaptureConfig::default()
            },
            move |f| {
                let _ = tx.send(f);
            },
            |_| {},
        )
        .unwrap();
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        drop(capture);
        // 스레드가 끝났으면 통로도 닫혀 있다 (남은 것만 읽고 끝)
        while rx.try_recv().is_ok() {}
        assert_eq!(rx.try_recv().err(), Some(mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn windows_without_a_title_are_left_out() {
        assert!(can_show(SourceKind::Window, "메모"));
        assert!(!can_show(SourceKind::Window, "  "));
        assert!(can_show(SourceKind::Screen, ""));
    }
}
