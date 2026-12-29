//! 앱의 화면 공유: 공유 대상 고르기, 공유 버튼, 상대가 공유한 화면 그리기.
//!
//! - 공유 대상 목록은 백그라운드에서 읽는다. Mac은 목록을 읽을 때 화면 기록 권한을 물을 수 있어서
//!   앱을 켤 때는 읽지 않고, 기본으로 macOS 고르기 화면을 쓴다. ↻ 버튼을 누르면 목록을 읽는다.
//! - 상대 화면은 받은 프레임을 한 칸짜리 자리에 넣고, UI는 가장 최근 것만 그린다. 색은 되도록
//!   GPU에서 바꾼다 ([`crate::gpu_video`]).

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use jojal_core::call::RemoteVideo;
use jojal_core::capture::{
    can_capture_screen_without_list, has_system_picker, list_sources, share_targets, CaptureConfig,
    CaptureTarget, ShareTargets, SourceKind, DEFAULT_FPS,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use tokio::sync::mpsc::UnboundedSender;

use crate::call::UiCommand;
use crate::gpu_video::{self, Picture, Place};
use crate::{AppWindow, ShareSource};

thread_local! {
    /// 콤보 박스 번호 → 공유 대상 (UI 스레드 전용)
    static TARGETS: RefCell<Vec<CaptureTarget>> = RefCell::default();
}

/// 고를 수 있는 fps (콤보 박스에 이 순서로 보인다).
const FPS_OPTIONS: [u32; 2] = [30, 60];

/// 콤보 박스에 보일 fps 이름.
fn fps_labels() -> Vec<String> {
    FPS_OPTIONS.iter().map(|f| format!("{f}fps")).collect()
}

/// 처음 골라 둘 fps 칸 (기본 fps).
fn default_fps_index() -> i32 {
    FPS_OPTIONS
        .iter()
        .position(|&f| f == DEFAULT_FPS)
        .unwrap_or(0) as i32
}

/// 공유 버튼과 대상 목록을 연결한다.
pub fn wire(
    window: &AppWindow,
    commands: &UnboundedSender<UiCommand>,
    rt: &tokio::runtime::Handle,
) {
    // 처음 목록. Mac은 화면 기록 권한을 묻지 않도록 창 목록을 바로 읽지 않는다.
    set_targets(window, initial_targets(has_system_picker()));
    let fps: Vec<SharedString> = fps_labels().into_iter().map(Into::into).collect();
    window.set_share_fps_options(ModelRc::new(VecModel::from(fps)));
    window.set_share_fps_index(default_fps_index());
    if !has_system_picker() {
        refresh(window.as_weak(), rt);
    }
    let weak = window.as_weak();
    let handle = rt.clone();
    window.on_refresh_share_sources(move || refresh(weak.clone(), &handle));
    wire_buttons(window, commands);
}

fn wire_buttons(window: &AppWindow, commands: &UnboundedSender<UiCommand>) {
    // 전깃줄에 앉은 사람의 메뉴도 여기서 잇는다.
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
        if w.get_remote_sharing() {
            return; // 한 번에 한 사람만 공유한다
        }
        // 공유할 대상을 고르는 큰 창을 열고 목록을 새로 읽는다.
        w.set_share_picker_open(true);
        w.invoke_refresh_share_sources();
    });

    let weak = window.as_weak();
    window.on_cancel_share_picker(move || {
        if let Some(w) = weak.upgrade() {
            w.set_share_picker_open(false);
        }
    });

    let weak = window.as_weak();
    window.on_pick_share_source(move |index| {
        let Some(w) = weak.upgrade() else { return };
        pick_source(&w, index);
    });

    let weak = window.as_weak();
    let tx = commands.clone();
    window.on_start_share(move || {
        let Some(w) = weak.upgrade() else { return };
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
        w.set_share_picker_open(false);
        w.set_share_starting(true);
        let _ = tx.send(UiCommand::StartShare(CaptureConfig {
            target,
            fps,
            audio: w.get_share_audio(),
            ..CaptureConfig::default()
        }));
    });
}

fn initial_targets(picker: bool) -> Vec<(String, CaptureTarget)> {
    let mut v = Vec::new();
    if picker {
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

/// "컴퓨터 소리도 공유"를 켠 채로 시작할지.
///
/// 창 하나를 공유해도 컴퓨터 전체 소리가 가므로(알림음, 다른 앱의 음악), 창이면 끈 채로 시작한다.
/// 화면 전체와 시험 영상(시험음)은 켠 채로 시작한다. 고른 뒤에 직접 바꿀 수 있다.
fn sound_by_default(target: &CaptureTarget) -> bool {
    match target {
        CaptureTarget::Screen(_)
        | CaptureTarget::TestPattern { .. }
        | CaptureTarget::MovingWindow { .. }
        | CaptureTarget::StillWindow { .. } => true,
        CaptureTarget::Window(_) | CaptureTarget::Picker => false,
    }
}

/// 공유할 대상을 고르고, 소리 기본값을 그 대상에 맞춘다.
fn pick_source(window: &AppWindow, index: i32) {
    window.set_share_source_index(index);
    let target = TARGETS.with(|t| t.borrow().get(index.max(0) as usize).cloned());
    if let Some(target) = target {
        window.set_share_audio(sound_by_default(&target));
    }
}

/// 고르는 창의 한 줄. 창과 화면은 그림으로 구별하므로 이름에서 "창:"은 뺀다.
fn source_row(label: &str, target: &CaptureTarget) -> ShareSource {
    ShareSource {
        name: label.strip_prefix("창: ").unwrap_or(label).into(),
        screen: !matches!(target, CaptureTarget::Window(_) | CaptureTarget::Picker),
    }
}

fn set_targets(window: &AppWindow, targets: Vec<(String, CaptureTarget)>) {
    let sources: Vec<ShareSource> = targets.iter().map(|(l, t)| source_row(l, t)).collect();
    window.set_share_sources(ModelRc::new(VecModel::from(sources)));
    TARGETS.with(|t| *t.borrow_mut() = targets.into_iter().map(|(_, t)| t).collect());
    pick_source(window, 0);
}

/// 공유할 수 있는 대상을 읽는다.
///
/// Mac(고르기 화면이 있음)은 창을 macOS 고르기 화면에서 고르므로 창 목록을 읽지 않는다.
/// 목록에서 고른 Mac 창은 한 장씩 떠 오는 옛 방식이라 느리고, 읽을 때 권한도 물어서다.
fn read_targets(
    picker: bool,
    screen_without_list: bool,
    list: impl Fn(SourceKind) -> anyhow::Result<Vec<jojal_core::capture::SourceInfo>>,
) -> ShareTargets {
    let windows = if picker {
        Ok(Vec::new())
    } else {
        list(SourceKind::Window)
    };
    share_targets(
        picker,
        windows,
        list(SourceKind::Screen),
        screen_without_list,
    )
}

/// 창과 화면 목록을 다시 읽는다 (백그라운드).
fn refresh(weak: Weak<AppWindow>, rt: &tokio::runtime::Handle) {
    rt.spawn_blocking(move || {
        let t = read_targets(
            has_system_picker(),
            can_capture_screen_without_list(),
            list_sources,
        );
        let notice = t.notice();
        if let Some(n) = &notice {
            log::warn!("공유 목록을 다 읽지 못함: {n}");
        }
        let _ = weak.upgrade_in_event_loop(move |w| {
            set_targets(&w, t.items);
            if let Some(n) = notice {
                w.set_status_text(n.into());
            }
        });
    });
}

/// 읽은 창과 화면으로 공유 목록을 만든다 (시험용, 운영체제와 상관없이 같은 결과).
#[cfg(test)]
fn found_targets(
    picker: bool,
    windows: Vec<jojal_core::capture::SourceInfo>,
    screens: Vec<jojal_core::capture::SourceInfo>,
) -> Vec<(String, CaptureTarget)> {
    share_targets(picker, Ok(windows), Ok(screens), false).items
}

/// 상대 화면을 그릴 자리 (한 칸). UI가 바쁘면 오래된 프레임은 버린다.
///
/// 한 통화에서 한 사람만 공유한다. 누구인지는 통화 엔진이 정해 알려 준다.
pub struct RemoteSlot {
    pending: Mutex<Option<Picture>>,
    scheduled: AtomicBool,
    /// 다음 프레임을 색을 바꾸지 않고 넘겨도 되는지 (화면 스레드가 알려 준다)
    gpu: AtomicBool,
    window: Weak<AppWindow>,
    /// 공유 중이라 화면에 나오는 친구
    sharer: Mutex<Option<String>>,
    /// 소리 없이 공유한다고 알려 온 친구들
    silent: Mutex<HashSet<String>>,
}

impl RemoteSlot {
    pub fn new(window: Weak<AppWindow>) -> Arc<Self> {
        Arc::new(Self {
            pending: Mutex::new(None),
            scheduled: AtomicBool::new(false),
            gpu: AtomicBool::new(false),
            window,
            sharer: Mutex::new(None),
            silent: Mutex::default(),
        })
    }

    /// 친구가 공유를 켜거나 껐다.
    pub fn set_sharing(&self, name: &str, sharing: bool) {
        let mut s = self.sharer.lock().unwrap_or_else(|e| e.into_inner());
        if sharing {
            *s = Some(name.to_owned());
        } else {
            if s.as_deref() == Some(name) {
                *s = None;
            }
            self.set_sound(name, true);
        }
    }

    /// 친구가 화면과 함께 소리를 보내는지 알려 왔다. 공유를 시작하기 바로 전에 올 수 있다.
    pub fn set_sound(&self, name: &str, on: bool) {
        let mut silent = self.silent.lock().unwrap_or_else(|e| e.into_inner());
        if on {
            silent.remove(name);
        } else {
            silent.insert(name.to_owned());
        }
    }

    /// 보고 있는 화면에 소리가 있는지
    pub fn has_sound(&self) -> bool {
        self.sharer().is_some_and(|name| {
            let silent = self.silent.lock().unwrap_or_else(|e| e.into_inner());
            !silent.contains(&name)
        })
    }

    /// 지금 화면에 보여 줄 친구.
    pub fn sharer(&self) -> Option<String> {
        self.sharer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn clear(&self) {
        self.sharer.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.silent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn submit(self: &Arc<Self>, picture: impl Into<Picture>) {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(picture.into());
        if !self.scheduled.swap(true, Ordering::AcqRel) {
            let slot = self.clone();
            let _ = self.window.upgrade_in_event_loop(move |w| {
                slot.scheduled.store(false, Ordering::Release);
                let taken = slot
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(picture) = taken {
                    let gpu = gpu_video::show(&w, Place::Friend, picture);
                    slot.gpu.store(gpu, Ordering::Release);
                }
            });
        }
    }
}

/// 친구 화면 프레임을 받아 화면에 넣는다. 그 친구가 지금 보여 줄 사람일 때만 넣는다.
/// 연결이 끝나면 끝난다.
pub async fn show_remote(name: String, mut video: RemoteVideo, slot: Arc<RemoteSlot>) {
    while let Some(frame) = video.next_frame().await {
        if slot.sharer().as_deref() != Some(name.as_str()) {
            continue;
        }
        if frame.buffer.width() == 0 || frame.buffer.height() == 0 {
            continue;
        }
        slot.submit(Picture::new(frame.buffer, slot.gpu.load(Ordering::Acquire)));
    }
}

#[cfg(test)]
mod view;

#[cfg(test)]
mod tests {
    use slint::{Model, SharedPixelBuffer};
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::testing::{on_ui, pump, window};
    use jojal_core::capture::SourceInfo;

    const PATTERN: CaptureTarget = CaptureTarget::TestPattern {
        width: 1920,
        height: 1080,
    };

    #[test]
    fn first_list_does_not_need_permission() {
        let targets = |picker| -> Vec<_> {
            initial_targets(picker)
                .into_iter()
                .map(|(_, t)| t)
                .collect()
        };
        assert_eq!(
            targets(true),
            [CaptureTarget::Picker, CaptureTarget::Screen(None), PATTERN]
        );
        assert_eq!(
            targets(false),
            [
                CaptureTarget::Window(None),
                CaptureTarget::Screen(None),
                PATTERN
            ]
        );
    }

    fn source(kind: SourceKind, id: u64, title: &str) -> SourceInfo {
        SourceInfo {
            kind,
            id,
            title: title.into(),
        }
    }

    #[test]
    fn windows_and_screens_are_listed_by_name() {
        let window = source(SourceKind::Window, 7, "메모");
        let screen = |id| source(SourceKind::Screen, id, "");
        assert_eq!(
            found_targets(true, vec![window.clone()], vec![screen(1)]),
            [
                ("창 고르기 (macOS)".to_owned(), CaptureTarget::Picker),
                ("창: 메모".to_owned(), CaptureTarget::Window(Some(7))),
                ("화면 전체".to_owned(), CaptureTarget::Screen(Some(1))),
                ("시험 영상 1080p".to_owned(), PATTERN),
            ]
        );
        let labels =
            |v: Vec<(String, CaptureTarget)>| -> Vec<_> { v.into_iter().map(|(l, _)| l).collect() };
        assert_eq!(
            labels(found_targets(false, vec![], vec![screen(1), screen(2)])),
            ["화면 1", "화면 2", "시험 영상 1080p"]
        );
        // 아무것도 읽지 못해도 창을 공유해 볼 수는 있다
        assert_eq!(
            labels(found_targets(false, vec![], vec![])),
            ["첫 번째 창", "시험 영상 1080p"]
        );
    }

    #[test]
    fn share_button_sends_what_is_chosen() {
        on_ui(|| {
            let w = window();
            let (tx, mut commands) = unbounded_channel();
            wire_buttons(&w, &tx);
            set_targets(&w, initial_targets(true));
            assert_eq!(w.get_share_sources().row_count(), 3);
            assert_eq!(w.get_share_source_index(), 0);

            // 모달에서 대상과 fps를 고르고 "공유 시작"을 누른다.
            let mut press = |index, fps| {
                w.set_status_text("".into());
                w.set_share_starting(false);
                w.set_share_picker_open(true);
                w.set_share_source_index(index);
                w.set_share_fps_index(fps);
                w.invoke_start_share();
                (
                    commands.try_recv().ok(),
                    w.get_share_starting(),
                    w.get_status_text(),
                )
            };
            let (cmd, starting, text) = press(0, 0);
            assert!(matches!(cmd, Some(UiCommand::StartShare(c))
                if c.target == CaptureTarget::Picker && c.fps == 30));
            assert!(starting);
            assert!(text.contains("macOS 고르기 화면"));
            assert!(!w.get_share_picker_open(), "시작하면 모달이 닫힌다");
            let (cmd, _, text) = press(2, 1);
            assert!(
                matches!(cmd, Some(UiCommand::StartShare(c)) if c.target == PATTERN && c.fps == 60)
            );
            assert_eq!(text, "");
            let (cmd, starting, text) = press(9, 0);
            assert!(cmd.is_none() && !starting);
            assert_eq!(text, "공유할 대상을 골라 주세요");
            assert!(w.get_share_picker_open(), "고르지 못했으면 모달이 남는다");

            w.set_share_picker_open(false);
            w.set_sharing(true);
            w.invoke_toggle_share();
            assert!(matches!(commands.try_recv(), Ok(UiCommand::StopShare)));
            assert!(
                !w.get_share_picker_open(),
                "공유 중에는 모달 없이 바로 멈춘다"
            );
            w.invoke_kick_peer("가".into());
            assert!(matches!(commands.try_recv(), Ok(UiCommand::Kick(n)) if n == "가"));
            w.invoke_block_peer("나".into());
            assert!(matches!(commands.try_recv(), Ok(UiCommand::Block(n)) if n == "나"));

            // 새 목록을 받으면 없어진 대상을 가리키지 않게 처음으로 돌아간다
            w.set_share_source_index(2);
            set_targets(&w, found_targets(false, vec![], vec![]));
            assert_eq!(w.get_share_source_index(), 0);
        });
    }

    #[test]
    fn computer_sound_can_be_switched_off_in_the_picker() {
        on_ui(|| {
            let w = window();
            let (tx, mut commands) = unbounded_channel();
            wire_buttons(&w, &tx);
            set_targets(&w, initial_targets(false));
            assert!(!w.get_share_audio(), "첫 번째 창은 소리를 끈 채로 시작한다");
            let mut start = |audio| {
                w.set_share_picker_open(true);
                w.set_share_audio(audio);
                w.invoke_start_share();
                match commands.try_recv() {
                    Ok(UiCommand::StartShare(c)) => c.audio,
                    _ => panic!("공유를 시작하지 않음"),
                }
            };
            assert!(start(true));
            assert!(!start(false));
        });
    }

    #[test]
    fn computer_sound_is_on_for_whole_screens_and_off_for_one_window() {
        assert!(sound_by_default(&CaptureTarget::Screen(None)));
        assert!(sound_by_default(&CaptureTarget::Screen(Some(3))));
        assert!(sound_by_default(&PATTERN), "시험 영상은 시험음을 보낸다");
        // 창 하나를 공유해도 컴퓨터 전체 소리가 가므로, 창이면 끈 채로 시작한다
        assert!(!sound_by_default(&CaptureTarget::Picker));
        assert!(!sound_by_default(&CaptureTarget::Window(None)));
        assert!(!sound_by_default(&CaptureTarget::Window(Some(7))));
    }

    #[test]
    fn picking_a_target_sets_the_sound_default() {
        on_ui(|| {
            let w = window();
            let (tx, mut commands) = unbounded_channel();
            wire_buttons(&w, &tx);
            // 맥: 창 고르기, 화면 전체, 시험 영상. 목록을 받으면 첫째(창 고르기)를 가리킨다
            set_targets(&w, initial_targets(true));
            assert!(!w.get_share_audio(), "창 고르기는 소리를 끈 채로 시작");
            w.invoke_pick_share_source(1);
            assert_eq!(w.get_share_source_index(), 1);
            assert!(w.get_share_audio(), "화면 전체는 소리를 켠 채로");
            w.invoke_pick_share_source(0);
            assert!(!w.get_share_audio());
            // 창을 고른 뒤 직접 켜면 소리가 간다
            w.set_share_audio(true);
            w.set_share_picker_open(true);
            w.invoke_start_share();
            assert!(matches!(commands.try_recv(), Ok(UiCommand::StartShare(c))
                if c.target == CaptureTarget::Picker && c.audio));
            // 윈도우의 창 목록도 소리를 끈다
            let window_item = jojal_core::capture::SourceInfo {
                kind: jojal_core::capture::SourceKind::Window,
                id: 42,
                title: "메모장".into(),
            };
            set_targets(&w, found_targets(false, vec![window_item], vec![]));
            let at = TARGETS.with(|t| {
                t.borrow()
                    .iter()
                    .position(|t| *t == CaptureTarget::Window(Some(42)))
                    .unwrap()
            });
            w.invoke_pick_share_source(at as i32);
            assert!(!w.get_share_audio());
        });
    }

    #[test]
    fn one_friend_is_shown_at_a_time() {
        let slot = RemoteSlot::new(Weak::default());
        assert_eq!(slot.sharer(), None);
        slot.set_sharing("가", true);
        slot.set_sharing("나", false);
        assert_eq!(slot.sharer().as_deref(), Some("가"), "다른 사람이 나감");
        slot.set_sharing("가", false);
        assert_eq!(slot.sharer(), None);
        slot.set_sharing("나", true);
        slot.clear();
        assert_eq!(slot.sharer(), None);
    }

    /// 공유 소리 크기 4 (이슈 #209)
    #[test]
    fn it_knows_whether_any_share_has_sound() {
        let slot = RemoteSlot::new(Weak::default());
        assert!(!slot.has_sound());
        slot.set_sharing("가", true);
        assert!(slot.has_sound(), "알려 주지 않는 옛 앱");
        slot.set_sound("가", false);
        assert!(!slot.has_sound());
        slot.set_sound("가", true);
        assert!(slot.has_sound(), "도중에 켰다");
        slot.set_sound("가", false);
        slot.set_sharing("가", false);
        slot.set_sharing("가", true);
        assert!(slot.has_sound(), "새 공유는 새로 안다");
        // 다음 사람은 앞사람과 따로 안다.
        slot.set_sharing("가", false);
        slot.set_sound("나", false);
        assert!(!slot.has_sound(), "아직 공유하지 않는다");
        slot.set_sharing("나", true);
        assert!(!slot.has_sound());
        slot.clear();
        assert!(!slot.has_sound());
        slot.set_sharing("나", true);
        assert!(slot.has_sound());
    }

    #[test]
    fn the_button_does_nothing_while_a_friend_shares() {
        on_ui(|| {
            let w = window();
            let (tx, mut commands) = unbounded_channel();
            wire_buttons(&w, &tx);
            w.set_remote_sharing(true);
            w.invoke_toggle_share();
            assert!(!w.get_share_picker_open() && commands.try_recv().is_err());
            w.set_remote_sharing(false);
            w.invoke_toggle_share();
            assert!(w.get_share_picker_open());
        });
    }

    #[test]
    fn only_the_newest_frame_is_drawn() {
        on_ui(|| {
            let w = window();
            let slot = RemoteSlot::new(w.as_weak());
            let width = |w: &AppWindow| w.get_remote_frame().size().width;
            slot.submit(SharedPixelBuffer::new(2, 2));
            slot.submit(SharedPixelBuffer::new(4, 2));
            assert_eq!(width(&w), 0, "화면 스레드가 가져가기 전");
            pump();
            assert_eq!(width(&w), 4);
            slot.submit(SharedPixelBuffer::new(6, 2));
            pump();
            assert_eq!(width(&w), 6, "한 번 그린 뒤에도 다음 장이 그려짐");
        });
    }

    #[test]
    fn share_button_opens_the_picker_with_a_fresh_list() {
        on_ui(|| {
            let w = window();
            let (tx, mut commands) = unbounded_channel();
            wire_buttons(&w, &tx);
            let refreshed = std::rc::Rc::new(std::cell::Cell::new(0));
            let r = refreshed.clone();
            w.on_refresh_share_sources(move || r.set(r.get() + 1));
            w.invoke_toggle_share();
            assert!(w.get_share_picker_open(), "모달이 열린다");
            assert_eq!(refreshed.get(), 1, "열 때 목록을 새로 읽는다");
            assert!(
                commands.try_recv().is_err(),
                "아직 아무것도 공유하지 않는다"
            );
            // 취소하면 닫히기만 한다.
            w.invoke_cancel_share_picker();
            assert!(!w.get_share_picker_open());
            assert!(commands.try_recv().is_err());
            assert!(!w.get_share_starting());
        });
    }

    #[test]
    fn mac_picker_list_does_not_read_windows() {
        use std::cell::RefCell;
        let asked = RefCell::new(Vec::new());
        let list = |kind: SourceKind| {
            asked.borrow_mut().push(kind);
            Ok(vec![])
        };
        let t = read_targets(true, true, list);
        assert_eq!(
            *asked.borrow(),
            [SourceKind::Screen],
            "Mac은 창 목록을 읽지 않는다"
        );
        assert_eq!(
            t.items.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(),
            ["창 고르기 (macOS)", "화면 전체", "시험 영상 1080p"]
        );
        asked.borrow_mut().clear();
        let _ = read_targets(false, false, list);
        assert_eq!(
            *asked.borrow(),
            [SourceKind::Window, SourceKind::Screen],
            "다른 운영체제는 창 목록에서 바로 고른다"
        );
    }

    #[test]
    fn fps_choice_starts_at_the_default_60fps() {
        let labels = fps_labels();
        assert_eq!(
            labels,
            ["30fps", "60fps"],
            "보이는 이름이 고를 수 있는 값과 같다"
        );
        let i = default_fps_index();
        assert_eq!(FPS_OPTIONS[i as usize], DEFAULT_FPS);
        assert_eq!(FPS_OPTIONS[i as usize], 60);
    }
}
