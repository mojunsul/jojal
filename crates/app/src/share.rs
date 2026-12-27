//! 앱의 화면 공유: 공유 대상 고르기, 공유 버튼, 상대가 공유한 화면 그리기.
//!
//! - 공유 대상 목록은 백그라운드에서 읽는다. Mac은 목록을 읽을 때 화면 기록 권한을 물을 수 있어서
//!   앱을 켤 때는 읽지 않고, 기본으로 macOS 고르기 화면을 쓴다. ↻ 버튼을 누르면 목록을 읽는다.
//! - 상대 화면은 받은 프레임을 RGBA로 바꿔 한 칸짜리 자리에 넣고, UI는 가장 최근 것만 그린다.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use jojal_core::call::RemoteVideo;
use jojal_core::capture::{
    has_system_picker, list_sources, CaptureConfig, CaptureTarget, SourceKind, DEFAULT_FPS,
};
use jojal_core::video::write_rgba;
use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel, Weak,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::call::UiCommand;
use crate::AppWindow;

thread_local! {
    /// 콤보 박스 번호 → 공유 대상 (UI 스레드 전용)
    static TARGETS: RefCell<Vec<CaptureTarget>> = RefCell::default();
}

/// 고를 수 있는 fps (콤보 박스 순서와 같아야 함).
const FPS_OPTIONS: [u32; 2] = [DEFAULT_FPS, 60];

/// 공유 버튼과 대상 목록을 연결한다.
pub fn wire(
    window: &AppWindow,
    commands: &UnboundedSender<UiCommand>,
    rt: &tokio::runtime::Handle,
) {
    // 처음 목록. Mac은 화면 기록 권한을 묻지 않도록 창 목록을 바로 읽지 않는다.
    set_targets(window, initial_targets());
    if !has_system_picker() {
        refresh(window.as_weak(), rt);
    }

    let weak = window.as_weak();
    let handle = rt.clone();
    window.on_refresh_share_sources(move || refresh(weak.clone(), &handle));

    // 무대의 친구 칸 단추도 여기서 잇는다 (화면 공유와 같은 무대에 있다).
    let tx = commands.clone();
    window.on_kick_peer(move |name| {
        let _ = tx.send(UiCommand::Kick(name.to_string()));
    });
    let tx = commands.clone();
    window.on_block_peer(move |name| {
        let _ = tx.send(UiCommand::Block(name.to_string()));
    });

    let weak = window.as_weak();
    let tx = commands.clone();
    window.on_toggle_share(move || {
        let Some(w) = weak.upgrade() else { return };
        if w.get_sharing() {
            let _ = tx.send(UiCommand::StopShare);
            return;
        }
        let index = w.get_share_source_index().max(0) as usize;
        let Some(target) = TARGETS.with(|t| t.borrow().get(index).cloned()) else {
            w.set_status_text("공유할 대상을 골라 주세요".into());
            return;
        };
        let fps = FPS_OPTIONS
            .get(w.get_share_fps_index().max(0) as usize)
            .copied()
            .unwrap_or(DEFAULT_FPS);
        if target == CaptureTarget::Picker {
            w.set_status_text("macOS 고르기 화면에서 공유할 창을 골라 주세요".into());
        }
        w.set_share_starting(true);
        let _ = tx.send(UiCommand::StartShare(CaptureConfig {
            target,
            fps,
            ..CaptureConfig::default()
        }));
    });
}

fn initial_targets() -> Vec<(String, CaptureTarget)> {
    let mut v = Vec::new();
    if has_system_picker() {
        v.push(("창 고르기 (macOS)".to_owned(), CaptureTarget::Picker));
    } else {
        v.push(("첫 번째 창".to_owned(), CaptureTarget::Window(None)));
    }
    v.push(("화면 전체".to_owned(), CaptureTarget::Screen(None)));
    v.push((
        "시험 영상 1080p".to_owned(),
        CaptureTarget::TestPattern {
            width: 1920,
            height: 1080,
        },
    ));
    v
}

fn set_targets(window: &AppWindow, targets: Vec<(String, CaptureTarget)>) {
    let labels: Vec<SharedString> = targets.iter().map(|(l, _)| l.as_str().into()).collect();
    window.set_share_sources(ModelRc::new(VecModel::from(labels)));
    window.set_share_source_index(0);
    TARGETS.with(|t| *t.borrow_mut() = targets.into_iter().map(|(_, t)| t).collect());
}

/// 창과 화면 목록을 다시 읽는다 (백그라운드).
fn refresh(weak: Weak<AppWindow>, rt: &tokio::runtime::Handle) {
    rt.spawn_blocking(move || {
        let mut targets = Vec::new();
        if has_system_picker() {
            targets.push(("창 고르기 (macOS)".to_owned(), CaptureTarget::Picker));
        }
        let windows = list_sources(SourceKind::Window).unwrap_or_default();
        for w in windows {
            targets.push((
                format!("창: {}", w.title),
                CaptureTarget::Window(Some(w.id)),
            ));
        }
        let screens = list_sources(SourceKind::Screen).unwrap_or_default();
        let many = screens.len() > 1;
        for (i, s) in screens.into_iter().enumerate() {
            let label = if many {
                format!("화면 {}", i + 1)
            } else {
                "화면 전체".to_owned()
            };
            targets.push((label, CaptureTarget::Screen(Some(s.id))));
        }
        if targets.is_empty() {
            targets.push(("첫 번째 창".to_owned(), CaptureTarget::Window(None)));
        }
        targets.push((
            "시험 영상 1080p".to_owned(),
            CaptureTarget::TestPattern {
                width: 1920,
                height: 1080,
            },
        ));
        let _ = weak.upgrade_in_event_loop(move |w| set_targets(&w, targets));
    });
}

/// 상대 화면을 그릴 자리 (한 칸). UI가 바쁘면 오래된 프레임은 버린다.
///
/// 그룹 통화에서 여러 명이 공유하면 가장 나중에 공유를 시작한 사람의 화면을 보여 준다.
pub struct RemoteSlot {
    pending: Mutex<Option<SharedPixelBuffer<Rgba8Pixel>>>,
    scheduled: AtomicBool,
    window: Weak<AppWindow>,
    /// 공유 중인 친구들 (시작한 순서, 마지막이 화면에 나오는 사람)
    sharers: Mutex<Vec<String>>,
}

impl RemoteSlot {
    pub fn new(window: Weak<AppWindow>) -> Arc<Self> {
        Arc::new(Self {
            pending: Mutex::new(None),
            scheduled: AtomicBool::new(false),
            window,
            sharers: Mutex::new(Vec::new()),
        })
    }

    /// 친구가 공유를 켜거나 껐다.
    pub fn set_sharing(&self, name: &str, sharing: bool) {
        let mut s = self.sharers.lock().unwrap_or_else(|e| e.into_inner());
        s.retain(|n| n != name);
        if sharing {
            s.push(name.to_owned());
        }
    }

    /// 지금 화면에 보여 줄 친구.
    pub fn sharer(&self) -> Option<String> {
        self.sharers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .cloned()
    }

    pub fn clear(&self) {
        self.sharers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn submit(self: &Arc<Self>, buffer: SharedPixelBuffer<Rgba8Pixel>) {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(buffer);
        if !self.scheduled.swap(true, Ordering::AcqRel) {
            let slot = self.clone();
            let _ = self.window.upgrade_in_event_loop(move |w| {
                slot.scheduled.store(false, Ordering::Release);
                let taken = slot
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(buffer) = taken {
                    w.set_remote_frame(Image::from_rgba8(buffer));
                }
            });
        }
    }
}

/// 친구 화면 프레임을 받아 RGBA로 바꿔 화면에 넣는다. 그 친구가 지금 보여 줄 사람일 때만 넣는다.
/// 연결이 끝나면 끝난다.
pub async fn show_remote(name: String, mut video: RemoteVideo, slot: Arc<RemoteSlot>) {
    while let Some(frame) = video.next_frame().await {
        if slot.sharer().as_deref() != Some(name.as_str()) {
            continue;
        }
        let (w, h) = (frame.buffer.width(), frame.buffer.height());
        if w == 0 || h == 0 {
            continue;
        }
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
        write_rgba(frame.buffer.as_ref(), buffer.make_mut_bytes());
        slot.submit(buffer);
    }
}
