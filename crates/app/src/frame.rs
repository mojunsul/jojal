//! 창 단추(내리기, 키우기, 닫기). 창의 크기는 `app.slint`가 정하고 통화와 상관없이 그대로다 (이슈 #192).

use slint::{CloseRequestResponse, ComponentHandle};

use crate::{toast, AppWindow, Chrome};

/// 창 단추를 잇는다. 창을 만들면 바로 부른다.
pub fn wire(window: &AppWindow) {
    let chrome = window.global::<Chrome>();
    let weak = window.as_weak();
    chrome.on_minimize(move || with(&weak, |w| w.window().set_minimized(true)));
    let weak = window.as_weak();
    chrome.on_toggle_maximize(move || {
        with(&weak, |w| {
            w.window().set_maximized(!w.window().is_maximized())
        })
    });
    let weak = window.as_weak();
    chrome.on_close(move || {
        with(&weak, |w| {
            toast::close();
            let _ = w.hide();
        })
    });
    window.window().on_close_requested(|| {
        toast::close();
        CloseRequestResponse::HideWindow
    });
}

fn with(window: &slint::Weak<AppWindow>, f: impl FnOnce(&AppWindow)) {
    if let Some(w) = window.upgrade() {
        f(&w);
    }
}

#[cfg(test)]
mod tests {
    use i_slint_core::items::Orientation;
    use i_slint_core::window::WindowInner;
    use slint::LogicalSize;

    use super::*;
    use crate::testing::{find, find_all, on_ui, pump, window};

    /// 창이 처음 뜰 때의 크기와 줄일 수 있는 가장 작은 크기.
    fn wanted(w: &AppWindow) -> ((f32, f32), (f32, f32)) {
        let root = WindowInner::from_pub(w.window()).component();
        let info = |o| {
            i_slint_core::item_tree::ItemTreeRc::borrow_pin(&root)
                .as_ref()
                .layout_info(o)
        };
        let (h, v) = (info(Orientation::Horizontal), info(Orientation::Vertical));
        ((h.preferred, v.preferred), (h.min, v.min))
    }

    #[test]
    fn the_window_opens_wide_enough_for_a_call() {
        on_ui(|| {
            let w = AppWindow::new().unwrap();
            for phase in ["idle", "starting", "in-call"] {
                w.set_call_phase(phase.into());
                pump();
                assert_eq!(wanted(&w), ((974.0, 656.0), (760.0, 420.0)), "{phase}");
            }
        });
    }

    #[test]
    fn a_call_does_not_change_the_window() {
        on_ui(|| {
            let w = window();
            wire(&w);
            w.show().unwrap();
            for (width, height) in [(974, 656), (1100, 700), (760, 420)] {
                w.window()
                    .set_size(LogicalSize::new(width as f32, height as f32));
                let same = |what: &str| {
                    pump();
                    let s = w.window().size();
                    assert_eq!((s.width, s.height), (width, height), "{what}");
                };
                same("평소");
                for phase in ["starting", "in-call", "idle"] {
                    w.set_call_phase(phase.into());
                    same(phase);
                }
                w.set_video_on(true);
                same("속도 재기");
                w.set_video_on(false);
                same("속도 재기 끝");
            }
            w.hide().unwrap();
        });
    }

    #[test]
    fn info_is_one_click_away_before_and_during_a_call() {
        on_ui(|| {
            let w = window();
            w.set_call_phase("in-call".into());
            pump();
            let during = find(&w, "정보").absolute_position();
            assert_eq!(find_all(&w, "채팅").len(), 1);
            w.set_call_phase("idle".into());
            pump();
            let info = find(&w, "정보");
            assert_eq!(info.absolute_position(), during, "자리가 바뀌지 않는다");
            assert!(during.x > 800.0 && during.y < 40.0, "오른쪽 위");
            assert!(find_all(&w, "채팅").is_empty(), "아직 채팅이 없다");
            info.invoke_accessible_default_action();
            assert!(w.get_show_about());
        });
    }

    #[test]
    fn window_buttons_stay_at_the_top_right() {
        on_ui(|| {
            let w = window();
            for native in [false, true] {
                w.global::<Chrome>().set_native_buttons(native);
                for phase in ["idle", "in-call"] {
                    w.set_call_phase(phase.into());
                    pump();
                    let close = find_all(&w, "창 닫기");
                    if native {
                        assert!(close.is_empty(), "Mac은 운영체제가 그린다");
                    } else {
                        assert_eq!(close.len(), 1);
                        let right = close[0].absolute_position().x + close[0].size().width;
                        assert_eq!(right, 974.0, "{phase}");
                    }
                }
            }
        });
    }
}
