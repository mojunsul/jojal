//! Windows에서 창이 모니터를 빈틈없이 채우게 한다.
//!
//! 최대화한 창은 전체 화면으로 바꿔도 안쪽이 작업 표시줄 자리만큼 모자라고, 그림자를 켠 창은 위에 검은 줄이
//! 한 픽셀 생기고 그만큼 아래가 잘린다. 그래서 들어갈 때 둘 다 풀고 나올 때 되돌린다.

use std::cell::Cell;

use slint::winit_030::{winit, WinitWindowAccessor};
use slint::ComponentHandle;
use winit::platform::windows::{CornerPreference, WindowExtWindows};
use winit::window::{Fullscreen, Window};

use crate::AppWindow;

thread_local! {
    /// 창에서 들어갔으면 그때 최대화한 창이었는지
    static BEFORE: Cell<Option<bool>> = const { Cell::new(None) };
}

fn frame(win: &Window, on: bool) {
    win.set_undecorated_shadow(on);
    win.set_corner_preference(if on {
        CornerPreference::Round
    } else {
        CornerPreference::DoNotRound
    });
}

/// 전체 화면에 들어가기 바로 전에 부른다.
pub fn enter(w: &AppWindow) {
    w.window().with_winit_window(|win| {
        if win.fullscreen().is_some() {
            return;
        }
        // 최대화를 풀면 창이 다른 모니터로 갈 수 있어서 먼저 정한다.
        let monitor = win.current_monitor();
        let maximized = win.is_maximized();
        let skip = std::env::var("P_BREAK").unwrap_or_default();
        if maximized && skip != "max" {
            win.set_maximized(false);
        }
        if skip != "frame" {
            frame(win, false);
        }
        win.set_fullscreen(Some(Fullscreen::Borderless(monitor)));
        BEFORE.set(Some(maximized));
    });
}

/// 나올 때 부른다. 운영체제가 먼저 창을 줄였어도 된다.
pub fn leave(w: &AppWindow) {
    let Some(maximized) = BEFORE.take() else {
        return;
    };
    w.window().with_winit_window(|win| {
        win.set_fullscreen(None);
        frame(win, true);
        if maximized {
            win.set_maximized(true);
        }
    });
}
