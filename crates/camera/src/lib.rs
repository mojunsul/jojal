//! 카메라 읽기.
//!
//! 통화에서 얼굴을 보내려고 쓴다. 카메라를 고르고, 켜고, 찍힌 장면을 NV12로 넘긴다.
//! 켜지 못했거나 쓰다가 멈추면 까닭을 [`Problem`]으로 나눠 알려서, 앱이 무엇을 하면 되는지 말할 수 있다.
//!
//! - Mac: AVFoundation. 처음 켤 때 운영체제가 카메라를 허용할지 묻는다.
//! - Windows: Media Foundation. 설정의 카메라 접근이 꺼져 있으면 권한 없음으로 알린다.
//! - 그 밖의 운영체제: 지원하지 않음

#![deny(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
#[path = "mac.rs"]
mod os;
#[cfg(windows)]
#[allow(unsafe_code)]
#[path = "windows.rs"]
mod os;
#[cfg(not(any(target_os = "macos", windows)))]
#[path = "none.rs"]
mod os;

/// 연결된 카메라 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraInfo {
    /// 운영체제가 붙인 이름표. 다시 꽂아도 대개 같다. 사람에게는 보이지 않는다.
    pub id: String,
    /// 사람이 읽을 이름 (예: "FaceTime HD 카메라")
    pub name: String,
}

/// 카메라를 쓰지 못하는 까닭.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// 운영체제 설정에서 카메라를 허용하지 않음
    NoPermission,
    /// 연결된 카메라가 없음 (고른 카메라가 없어진 것도)
    NoCamera,
    /// 다른 앱이 쓰고 있음
    Busy,
    /// 쓰다가 뽑힘
    Unplugged,
    /// 그 밖의 까닭 (운영체제가 알려 준 글)
    Other(String),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Problem::NoPermission => {
                "카메라를 쓸 수 없어요. 시스템 설정에서 Jojal에 카메라를 허용해 주세요"
            }
            Problem::NoCamera => "연결된 카메라가 없어요",
            Problem::Busy => "다른 앱이 카메라를 쓰고 있어요",
            Problem::Unplugged => "카메라 연결이 끊겼어요",
            Problem::Other(reason) => return write!(f, "카메라를 켜지 못했어요 ({reason})"),
        })
    }
}

impl std::error::Error for Problem {}

/// 어떤 카메라를 어떻게 켤지.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// [`CameraInfo::id`]. `None`이면 운영체제의 기본 카메라.
    pub id: Option<String>,
    /// 바라는 크기. 카메라에 없으면 가장 가까운 크기로 켜므로, 받는 쪽이 줄여야 할 수 있다.
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// 찍힌 장면 하나 (NV12: 밝기 면 하나와 색 면 하나).
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub y: &'a [u8],
    pub stride_y: u32,
    pub uv: &'a [u8],
    pub stride_uv: u32,
}

impl Frame<'_> {
    /// 크기에 견줘 두 면의 길이가 모자라지 않은지. 모자란 장면은 넘기지 않는다.
    fn is_whole(&self) -> bool {
        let (w, h) = (self.width as usize, self.height as usize);
        // 색 면은 가로세로 절반이고 두 값(U, V)이 번갈아 있다.
        let (cw, ch) = (w.div_ceil(2) * 2, h.div_ceil(2));
        let enough = |plane: &[u8], stride: u32, row: usize, rows: usize| {
            let stride = stride as usize;
            stride >= row && plane.len() >= stride * (rows - 1) + row
        };
        w > 0
            && h > 0
            && enough(self.y, self.stride_y, w, h)
            && enough(self.uv, self.stride_uv, cw, ch)
    }
}

/// 찍힌 장면을 받는 곳. 카메라 스레드에서 불린다.
pub type OnFrame = Box<dyn FnMut(Frame<'_>) + Send + 'static>;
/// 쓰다가 멈췄을 때 까닭을 받는 곳. 한 번만 불린다. 내가 끄면 불리지 않는다.
pub type OnStopped = Box<dyn FnOnce(Problem) + Send + 'static>;

/// 연결된 카메라 목록. 권한이 없어도 이름은 보일 수 있다.
pub fn list() -> Result<Vec<CameraInfo>, Problem> {
    os::list()
}

/// 켜져 있는 카메라. 버리면 꺼진다.
pub struct CameraStream {
    stop: Arc<AtomicBool>,
    finished: mpsc::Receiver<()>,
}

impl std::fmt::Debug for CameraStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CameraStream")
    }
}

/// 첫 장면을 기다리는 시간. 느린 USB 카메라는 켜는 데 몇 초가 걸린다.
const FIRST_FRAME: Duration = Duration::from_secs(10);
/// 끌 때 카메라를 놓기를 기다리는 시간. 드라이버가 멎어 있어도 앱이 따라 멎지 않게 한다.
const LET_GO: Duration = Duration::from_secs(2);

/// 운영체제별 코드가 카메라 스레드에서 쓰는 것.
struct Session {
    stop: Arc<AtomicBool>,
    ready: Option<mpsc::Sender<Result<(), Problem>>>,
    on_frame: OnFrame,
    on_stopped: Option<OnStopped>,
}

impl Session {
    /// 그만 찍으라는 말이 있었는지.
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// 장면 하나를 넘긴다. 첫 장면이면 켜졌다고 알린다.
    #[cfg_attr(not(any(target_os = "macos", windows, test)), allow(dead_code))]
    fn frame(&mut self, frame: Frame<'_>) {
        if self.stopping() || !frame.is_whole() {
            return;
        }
        (self.on_frame)(frame);
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(Ok(()));
        }
    }

    /// 켜지 못했거나 쓰다가 멈춘 까닭을 알린다. 처음 것만 알린다.
    fn failed(&mut self, problem: Problem) {
        if let Some(ready) = self.ready.take() {
            // 아직 켜지지 않았으면 `start`가 돌려준다.
            self.on_stopped = None;
            let _ = ready.send(Err(problem));
        } else if let Some(stopped) = self.on_stopped.take() {
            if !self.stopping() {
                stopped(problem);
            }
        }
    }
}

impl CameraStream {
    /// 카메라를 켜고 첫 장면이 나올 때까지 기다린다.
    ///
    /// Mac에서 처음 켤 때는 사람이 허용 창에 답할 때까지 기다린다. UI 스레드가 아닌 곳에서 부른다.
    pub fn start(
        wanted: Wanted,
        on_frame: OnFrame,
        on_stopped: OnStopped,
    ) -> Result<Self, Problem> {
        os::ask_permission()?;
        Self::with(on_frame, on_stopped, move |session| {
            os::run(wanted, session)
        })
    }

    /// `run`을 카메라 스레드에서 돌리고 첫 장면을 기다린다.
    fn with(
        on_frame: OnFrame,
        on_stopped: OnStopped,
        run: impl FnOnce(&mut Session) + Send + 'static,
    ) -> Result<Self, Problem> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready) = mpsc::channel();
        let (finished_tx, finished) = mpsc::channel();
        let mut session = Session {
            stop: stop.clone(),
            ready: Some(ready_tx),
            on_frame,
            on_stopped: Some(on_stopped),
        };
        std::thread::Builder::new()
            .name("jojal-camera".into())
            .spawn(move || {
                run(&mut session);
                // 받는 곳까지 버린 다음에 끝났다고 알린다 (통로가 닫히는 것이 알림이다).
                drop(session);
                drop(finished_tx);
            })
            .map_err(|e| Problem::Other(e.to_string()))?;
        // 여기서 돌아가면 `stream`이 버려지면서 카메라를 놓는다.
        let stream = Self { stop, finished };
        match ready.recv_timeout(FIRST_FRAME) {
            Ok(Ok(())) => Ok(stream),
            Ok(Err(problem)) => Err(problem),
            Err(_) => Err(Problem::Other("카메라가 화면을 보내지 않아요".into())),
        }
    }
}

impl Drop for CameraStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.finished.recv_timeout(LET_GO);
    }
}

/// 카메라가 낼 수 있는 모양 하나.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// 압축해서 보내는 모양인지 (MJPEG 등). 풀어야 해서 CPU를 더 쓴다.
    pub packed: bool,
}

/// 바라는 크기와 fps에 가장 알맞은 모양의 번호.
///
/// 끊기지 않는 것을 먼저 보고, 그다음 바라는 크기보다 작지 않은 것 중 가장 작은 것을 고른다.
/// USB 카메라는 720p를 압축하지 않고 보내면 1초에 10장인 경우가 많아서, 크기만 보고 고르면 안 된다.
pub fn choose(shapes: &[Shape], wanted: &Wanted) -> Option<usize> {
    // 30장을 바라면 24장부터는 끊겨 보이지 않는다고 본다.
    let smooth_from = wanted.fps as f64 * SMOOTH;
    // 작을수록 좋은 순서로 늘어놓는다.
    let rank = |s: &Shape| {
        let slow = if s.fps >= smooth_from { 0.0 } else { -s.fps };
        let large = s.height >= wanted.height;
        let size = if large {
            s.height as i64
        } else {
            -(s.width as i64 * s.height as i64)
        };
        let width = (s.width as i64 - wanted.width as i64).abs();
        (s.fps < smooth_from, slow, !large, size, width, s.packed)
    };
    (0..shapes.len()).min_by(|a, b| {
        rank(&shapes[*a])
            .partial_cmp(&rank(&shapes[*b]))
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

/// 바라는 fps의 이 비율부터는 매끄럽다고 본다.
const SMOOTH: f64 = 0.8;

#[cfg(test)]
mod tests;
