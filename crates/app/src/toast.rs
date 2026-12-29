//! 전화가 오면 화면 오른쪽 위에 뜨는 작은 창 (이슈 #178).
//!
//! 창은 전화가 왔을 때 만들고 끝나면 버린다. 띄우지 못하면 시스템 알림이 대신한다
//! ([`crate::notify::ring`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use slint::winit_030::winit::window::WindowAttributes;
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Global, LogicalPosition, LogicalSize, Model, ModelRc, VecModel};

use crate::{birds, full_view, AppWindow, CallToast, NoticeItem, Theme, ThemeMode};

const WIDTH: f32 = 336.0;
/// 전화 하나의 높이.
const ROW: f32 = 62.0;
/// 화면 가장자리에서 띄우는 거리. Mac은 위쪽 메뉴 막대만큼 더 내린다.
const MARGIN: f32 = 24.0;
const TOP: f32 = if cfg!(target_os = "macos") {
    MARGIN + 28.0
} else {
    MARGIN
};

thread_local! {
    static OPEN: RefCell<Option<CallToast>> = const { RefCell::new(None) };
    /// 지금 만드는 창이 전화 창인지 ([`without_focus`]가 본다)
    static OPENING: Cell<bool> = const { Cell::new(false) };
}

/// 창을 만들 때 부른다. 전화 창이면 쓰던 앱의 입력을 빼앗지 않고, 작업 표시줄에도 넣지 않는다.
pub fn without_focus(attributes: WindowAttributes) -> WindowAttributes {
    if !OPENING.get() {
        return attributes;
    }
    #[cfg(target_os = "windows")]
    let attributes = {
        use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
        attributes.with_skip_taskbar(true)
    };
    attributes.with_active(false)
}

pub fn is_open() -> bool {
    OPEN.with_borrow(Option::is_some)
}

/// 떠 있는 동안 테마를 바꾸면 함께 바꾼다.
pub fn set_theme(mode: ThemeMode) {
    OPEN.with_borrow(|t| {
        if let Some(toast) = t {
            Theme::get(toast).set_mode(mode);
        }
    });
}

/// 앱 창을 닫을 때도 부른다. 남아 있으면 앱이 끝나지 않는다.
pub fn close() {
    if let Some(toast) = OPEN.take() {
        let _ = toast.hide();
    }
}

/// 목록에 있는 전화와 작은 창을 맞춘다: 없으면 닫고, 있으면 띄우거나 고친다.
pub fn sync(w: &AppWindow) {
    sync_for(w, full_view::shows_calls(w));
}

/// `inside`면 앱 안에서 보여 준다.
pub fn sync_for(w: &AppWindow, inside: bool) {
    let calls: Vec<NoticeItem> = w
        .get_notices()
        .iter()
        .filter(|n| n.kind == "call")
        .collect();
    let here = if inside { calls.clone() } else { vec![] };
    w.set_calls_here(Rc::new(VecModel::from(here)).into());
    if calls.is_empty() || inside {
        close();
        return;
    }
    let size = LogicalSize::new(WIDTH, ROW * calls.len() as f32);
    let calls: ModelRc<NoticeItem> = Rc::new(VecModel::from(calls)).into();
    let shown = OPEN.with_borrow(|open| {
        let toast = open.as_ref()?;
        toast.set_calls(calls.clone());
        toast.window().set_size(size);
        Some(())
    });
    if shown.is_some() {
        return;
    }
    OPENING.set(true);
    let opened = open(w, calls, size);
    OPENING.set(false);
    match opened {
        Ok(toast) => OPEN.set(Some(toast)),
        Err(e) => log::warn!("전화 창을 띄우지 못함: {e}"),
    }
}

fn open(
    w: &AppWindow,
    calls: ModelRc<NoticeItem>,
    size: LogicalSize,
) -> Result<CallToast, slint::PlatformError> {
    let toast = CallToast::new()?;
    birds::wire(&toast);
    toast.set_draws_corners(cfg!(target_os = "macos"));
    Theme::get(&toast).set_mode(Theme::get(w).get_mode());
    toast.set_calls(calls);
    let weak = w.as_weak();
    toast.on_answer(move |id, yes| {
        // 누르는 동안 창을 없애면 안 되므로, 이 일이 끝난 뒤에 답한다. 답하면 목록이 바뀌며 닫힌다.
        let _ = weak.upgrade_in_event_loop(move |w| w.invoke_answer_call(id, yes));
    });
    let screen = w.window().with_winit_window(|win| {
        let m = win.primary_monitor().or_else(|| win.current_monitor())?;
        let scale = m.scale_factor();
        let at = m.position().to_logical::<f32>(scale);
        let size = m.size().to_logical::<f32>(scale);
        Some((at.x, at.y, size.width))
    });
    if let Some((x, y, width)) = screen.flatten() {
        toast.window().set_position(corner(x, y, width));
    }
    toast.window().set_size(size);
    let typing_here = w.window().with_winit_window(|win| win.has_focus());
    toast.show()?;
    if cfg!(target_os = "macos") && typing_here == Some(true) {
        give_back_focus(w, &toast);
    }
    Ok(toast)
}

/// Mac은 같은 앱의 새 창이 입력을 가져간다. 앱 창에서 채팅을 쓰던 중이면 돌려준다.
/// 띄우자마자 돌려주면 듣지 않아서, 전화 창을 처음 그린 다음에 한다.
/// 다른 앱을 쓰던 중이면 그 앱의 입력은 그대로라 부르지 않는다.
fn give_back_focus(w: &AppWindow, toast: &CallToast) {
    let weak = w.as_weak();
    let mut back = Some(move || {
        if let Some(w) = weak.upgrade() {
            w.window().with_winit_window(|win| win.focus_window());
        }
    });
    let after_drawing = move |state, _: &slint::GraphicsAPI| {
        if matches!(state, slint::RenderingState::AfterRendering) {
            if let Some(back) = back.take() {
                slint::Timer::single_shot(Duration::ZERO, back);
            }
        }
    };
    // GPU 없이 그리면 그렸다는 신호가 없다. 그때는 돌려주지 못하고 기록만 남긴다.
    if let Err(e) = toast.window().set_rendering_notifier(after_drawing) {
        log::warn!("전화 창이 가져간 입력을 돌려주지 못함: {e}");
    }
}

/// 모니터의 오른쪽 위 구석.
fn corner(x: f32, y: f32, width: f32) -> LogicalPosition {
    LogicalPosition::new(x + width - WIDTH - MARGIN, y + TOP)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testing::{find, find_all, log, on_ui, pump, shows, window};

    fn call(id: &str, name: &str) -> NoticeItem {
        NoticeItem {
            kind: "call".into(),
            id: id.into(),
            name: name.into(),
            bird: 1,
            detail: "전화 왔어요".into(),
        }
    }

    fn ring(w: &AppWindow, calls: &[NoticeItem]) {
        w.set_notices(ModelRc::new(VecModel::from(calls.to_vec())));
        sync(w);
        pump();
    }

    /// 전화 한 통으로 창을 띄운다.
    pub fn ring_once(w: &AppWindow) {
        ring(w, &[call("1", "지우")]);
        assert!(is_open());
    }

    /// 떠 있는 전화 창을 본다.
    pub fn with_open<T>(look: impl FnOnce(&CallToast) -> T) -> T {
        look(&toast())
    }

    fn toast() -> CallToast {
        OPEN.with_borrow(|t| t.as_ref().unwrap().clone_strong())
    }

    #[test]
    fn a_call_opens_the_little_window_until_it_is_over() {
        on_ui(|| {
            let w = window();
            let request = NoticeItem {
                kind: "request".into(),
                ..call("r", "나은")
            };
            ring(&w, std::slice::from_ref(&request));
            assert!(!is_open(), "친구 요청으로는 뜨지 않는다");
            ring(&w, &[call("1", "지우"), request.clone()]);
            assert!(is_open());
            let t = toast();
            assert!(shows(&t, "지우") && shows(&t, "전화 왔어요") && !shows(&t, "나은"));
            let size = |t: &CallToast| t.window().size().to_logical(1.0);
            assert_eq!(size(&t), LogicalSize::new(336.0, 62.0));

            // 여러 통이면 아래로 쌓인다.
            ring(&w, &[call("1", "지우"), call("2", "민재")]);
            assert_eq!(size(&toast()), LogicalSize::new(336.0, 124.0));
            let y = |n: &str| find(&toast(), n).absolute_position().y;
            assert_eq!(y("민재 전화 받기") - y("지우 전화 받기"), 62.0);

            // 상대가 끊거나 시간이 지나면 목록에서 빠지고, 창도 사라진다.
            ring(&w, &[call("2", "민재")]);
            assert!(find_all(&toast(), "지우 전화 받기").is_empty());
            ring(&w, &[request]);
            assert!(!is_open());
        });
    }

    #[test]
    fn closing_the_app_window_takes_it_along() {
        on_ui(|| {
            for by_our_button in [true, false] {
                let w = window();
                crate::frame::wire(&w);
                w.show().unwrap();
                ring(&w, &[call("1", "지우")]);
                assert!(is_open());
                if by_our_button {
                    w.global::<crate::Chrome>().invoke_close();
                } else {
                    let ask = slint::platform::WindowEvent::CloseRequested;
                    w.window().dispatch_event(ask);
                }
                assert!(!is_open() && !w.window().is_visible());
            }
        });
    }

    #[test]
    fn answering_there_answers_the_call() {
        on_ui(|| {
            let w = window();
            let (answers, on_answer) = log::<(String, bool)>();
            w.on_answer_call(move |id, yes| on_answer((id.into(), yes)));
            ring(&w, &[call("1", "지우"), call("2", "민재")]);
            find(&toast(), "민재 전화 거절").invoke_accessible_default_action();
            find(&toast(), "지우 전화 받기").invoke_accessible_default_action();
            assert!(answers.borrow().is_empty(), "누르는 동안에는 답하지 않는다");
            pump();
            assert_eq!(*answers.borrow(), [("2".into(), false), ("1".into(), true)]);
            ring(&w, &[]);
        });
    }

    #[test]
    fn only_the_call_window_opens_without_focus() {
        let plain = WindowAttributes::default();
        assert!(without_focus(plain.clone()).active);
        OPENING.set(true);
        assert!(!without_focus(plain).active);
        OPENING.set(false);
    }

    #[test]
    fn it_sits_in_the_top_right_corner() {
        let at = corner(1440.0, 0.0, 1920.0);
        assert_eq!((at.x, at.y), (1440.0 + 1920.0 - 336.0 - 24.0, TOP));
    }
}
