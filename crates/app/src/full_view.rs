//! 친구 화면을 전체 화면으로 보기 (이슈 #208).
//!
//! 모양과 들어가고 나오는 일은 `ui/app.slint`과 `ui/full.slint`이 한다. 여기서는 전화가 왔을 때
//! 앱 안에 띄울지 작은 창([`crate::toast`])을 띄울지만 맞춘다.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use slint::winit_030::WinitWindowAccessor;
use slint::ComponentHandle;

use crate::{notify, toast, AppWindow};

/// 창을 만들면 바로 부른다.
pub fn wire(window: &AppWindow) {
    let weak = window.as_weak();
    window.on_full_view_changed(move || {
        if let Some(w) = weak.upgrade() {
            toast::sync(&w);
        }
    });
    let weak = window.as_weak();
    window.on_hide_pointer(move |hide| {
        if let Some(w) = weak.upgrade() {
            w.window()
                .with_winit_window(|win| win.set_cursor_visible(!hide));
        }
    });
}

/// 창이 앞으로 오거나 뒤로 갔을 때 부른다.
pub fn focus_changed(w: &AppWindow) {
    if w.get_full_view() {
        toast::sync(w);
    }
}

/// 전화를 앱 안에 보여 줄지. 전체 화면을 보고 있을 때만 그렇다.
/// 다른 앱을 쓰고 있으면 이 창이 안 보일 수 있으므로 작은 창이 뜬다.
pub fn shows_calls(w: &AppWindow) -> bool {
    w.get_full_view() && notify::is_focused(w)
}

/// 재는 모드에서 친구 화면을 보는 것처럼 꾸미고, 전체 화면에 들어갔다 나온 것을 적는다.
pub struct Visit {
    full: bool,
    before: Rc<Cell<Option<Frame>>>,
}

/// 창의 자리와 크기 (왼쪽, 위, 폭, 높이).
type Frame = (i32, i32, u32, u32);

#[derive(Debug, serde::Serialize)]
pub struct Visited {
    monitor: Option<(u32, u32)>,
    before: Option<Frame>,
    during: (u32, u32),
    after: Option<Frame>,
    entered: bool,
    buttons_hidden: bool,
    left: bool,
}

/// 창이 뜨거나 바뀐 뒤 자리잡을 때까지. Mac은 전체 화면으로 바뀌는 데 1초쯤 걸린다.
const SETTLE: Duration = Duration::from_secs(1);

fn frame(w: &AppWindow) -> Option<Frame> {
    let size = w.window().size();
    w.window()
        .with_winit_window(|win| win.outer_position().ok())
        .flatten()
        .map(|at| (at.x, at.y, size.width, size.height))
}

impl Visit {
    pub fn start(w: &AppWindow, full: bool) -> Self {
        w.set_call_phase("in-call".into());
        crate::call::upsert_peer(w, "시험", "", true);
        w.set_remote_sharing(true);
        let before = Rc::new(Cell::new(None));
        let (weak, seen) = (w.as_weak(), before.clone());
        slint::Timer::single_shot(SETTLE, move || {
            if let Some(w) = weak.upgrade() {
                seen.set(frame(&w));
                if full {
                    w.invoke_open_full();
                }
            }
        });
        Self { full, before }
    }

    /// 다 잰 뒤에 부른다. 창으로 나와서 자리잡을 때까지 기다린다.
    pub fn finish(self, w: &AppWindow) -> Result<Visited, slint::PlatformError> {
        let monitor = w.window().with_winit_window(|win| {
            let size = win.current_monitor()?.size();
            Some((size.width, size.height))
        });
        let is_full = || w.get_full_view() && w.window().is_fullscreen();
        let size = w.window().size();
        let (entered, buttons_hidden) = (is_full() == self.full, w.get_pointer_hidden());
        w.invoke_close_full();
        slint::Timer::single_shot(SETTLE * 2, || {
            let _ = slint::quit_event_loop();
        });
        slint::run_event_loop_until_quit()?;
        Ok(Visited {
            monitor: monitor.flatten(),
            before: self.before.get(),
            during: (size.width, size.height),
            after: frame(w),
            entered,
            buttons_hidden,
            left: !w.get_full_view() && !w.window().is_fullscreen(),
        })
    }
}

#[cfg(test)]
mod tests;
