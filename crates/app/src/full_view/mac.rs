//! Mac은 전체 화면에서 나온 창을 들어가기 전이 아니라 처음 떴을 때의 자리와 크기로 되돌린다.
//! 그래서 들어가기 전 모습을 적어 두었다가, 다 나온 뒤에 다시 맞춘다.

#![allow(unsafe_code)]

use std::cell::Cell;
use std::ptr::NonNull;
use std::time::Duration;

use block2::RcBlock;
use objc2_foundation::{NSNotification, NSNotificationCenter, NSString};
use slint::winit_030::{winit, WinitWindowAccessor};
use slint::ComponentHandle;
use winit::dpi::{PhysicalPosition, PhysicalSize};

use crate::AppWindow;

#[derive(Clone, Copy)]
struct Place {
    at: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    maximized: bool,
}

thread_local! {
    static BEFORE: Cell<Option<Place>> = const { Cell::new(None) };
}

/// 창이 전체 화면에서 다 나왔을 때를 기다린다. 줄어드는 중에 크기를 바꾸면 Mac이 무시한다.
pub fn wire(window: &AppWindow) {
    let weak = window.as_weak();
    let done = RcBlock::new(move |_: NonNull<NSNotification>| {
        let weak = weak.clone();
        // winit이 제 일을 마친 다음에 한다.
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(w) = weak.upgrade() {
                put_back(&w);
            }
        });
    });
    let name = NSString::from_str("NSWindowDidExitFullScreenNotification");
    // SAFETY: 창 알림은 창을 만든 이 스레드로만 오고, 블록은 창을 약하게만 잡는다.
    // 돌려받은 관찰자는 알림 센터가 앱이 끝날 때까지 들고 있다.
    unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(&name),
            None,
            None,
            &done,
        );
    }
}

/// 전체 화면에 들어가기 바로 전에 부른다.
pub fn remember(w: &AppWindow) {
    // 나오는 중에 다시 들어가면 먼저 적어 둔 것이 맞다.
    if BEFORE.get().is_some() {
        return;
    }
    let place = w.window().with_winit_window(|win| {
        if win.fullscreen().is_some() {
            return None;
        }
        Some(Place {
            at: win.outer_position().ok()?,
            size: win.inner_size(),
            maximized: win.is_maximized(),
        })
    });
    BEFORE.set(place.flatten());
}

fn put_back(w: &AppWindow) {
    if w.get_full_view() {
        return;
    }
    let Some(place) = BEFORE.take() else { return };
    w.window().with_winit_window(|win| {
        if place.maximized {
            win.set_maximized(true);
            return;
        }
        if win.inner_size() != place.size {
            let _ = win.request_inner_size(place.size);
        }
        if win.outer_position().ok() != Some(place.at) {
            win.set_outer_position(place.at);
        }
    });
}
