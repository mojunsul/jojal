//! 친구 화면을 전체 화면으로 보기 (이슈 #208).
//!
//! 모양과 들어가고 나오는 일은 `ui/app.slint`과 `ui/full.slint`이 한다. 여기서는 전화가 왔을 때
//! 앱 안에 띄울지 작은 창([`crate::toast`])을 띄울지만 맞춘다.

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

#[cfg(test)]
mod tests;
