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

#[cfg(target_os = "macos")]
mod mac;

/// 창을 만들면 바로 부른다.
pub fn wire(window: &AppWindow) {
    #[cfg(target_os = "macos")]
    mac::wire(window);
    let weak = window.as_weak();
    window.on_full_view_changed(move || {
        if let Some(w) = weak.upgrade() {
            #[cfg(target_os = "macos")]
            if w.get_full_view() {
                mac::remember(&w);
            }
            toast::sync(&w);
            watch_the_window(&w);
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

thread_local! {
    static WATCH: slint::Timer = slint::Timer::default();
}

/// 전체 화면인 동안 창이 저절로 줄어들었는지 가끔 본다. Mac의 초록 버튼으로 나오면
/// 창이 다 줄어든 뒤에야 상태가 바뀌어서 창 크기 알림만으로는 알 수 없다.
fn watch_the_window(w: &AppWindow) {
    let weak = w.as_weak();
    let look = move || {
        if let Some(w) = weak.upgrade() {
            let full = w
                .window()
                .with_winit_window(|win| win.fullscreen().is_some());
            leave_if_shrunk(&w, full);
        }
    };
    WATCH.with(|t| {
        if w.get_full_view() {
            t.start(slint::TimerMode::Repeated, Duration::from_millis(500), look);
        } else {
            t.stop();
        }
    });
}

/// `full`은 창이 정말 전체 화면인지. 창을 아직 볼 수 없으면 `None`.
fn leave_if_shrunk(w: &AppWindow, full: Option<bool>) {
    if full == Some(false) {
        w.invoke_close_full();
    }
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
    /// 최대화한 창에서 들어가기 전과, 버튼으로 나온 뒤
    maximized: [Option<Frame>; 2],
    /// 다시 들어간 뒤 운영체제가 창을 줄였을 때 앱도 나왔는지
    followed_the_system: bool,
    /// 그때의 창
    after_system: Option<Frame>,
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

/// 화면보다 큰 창은 운영체제가 줄여 두었다가 되돌리므로, 먼저 화면 안에 넉넉히 들어오게 한다.
fn fit_the_monitor(w: &AppWindow) {
    let Some(Some(monitor)) = w.window().with_winit_window(|win| win.current_monitor()) else {
        return;
    };
    if std::env::var_os("P_KEEP").is_some() {
        return;
    }
    if let Some((x, y)) = probe("P_SET") {
        w.window().set_size(slint::PhysicalSize::new(x, y));
        if let Some((x, y)) = probe("P_MOVE") {
            w.window()
                .set_position(slint::PhysicalPosition::new(x as i32, y as i32));
        }
        return;
    }
    let size = w.window().size();
    let room = monitor.size();
    let (width, height) = (room.width * 4 / 5, room.height * 3 / 4);
    if size.width > width || size.height > height {
        w.window().set_size(slint::PhysicalSize::new(
            size.width.min(width),
            size.height.min(height),
        ));
    }
}

pub fn probe(name: &str) -> Option<(u32, u32)> {
    let v = std::env::var(name).ok()?;
    let (a, b) = v.split_once('x')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn trace(w: &AppWindow) {
    let weak = w.as_weak();
    let t0 = std::time::Instant::now();
    let last = Rc::new(std::cell::RefCell::new(String::new()));
    let timer = Box::leak(Box::new(slint::Timer::default()));
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(30), move || {
        let Some(w) = weak.upgrade() else { return };
        let s = w.window().size();
        let line = w
            .window()
            .with_winit_window(|win| {
                format!(
                    "pos {:?} outer {:?} inner {:?} slint {}x{} zoomed {} fs {} full_view {}",
                    win.outer_position().map(|p| (p.x, p.y)).ok(),
                    <(u32, u32)>::from(win.outer_size()),
                    <(u32, u32)>::from(win.inner_size()),
                    s.width, s.height,
                    win.is_maximized(),
                    win.fullscreen().is_some(),
                    w.get_full_view(),
                )
            })
            .unwrap_or_default();
        if *last.borrow() != line {
            println!("TRACE {:>6} {line}", t0.elapsed().as_millis());
            *last.borrow_mut() = line;
        }
    });
}

fn is_out(w: &AppWindow) -> bool {
    !w.get_full_view() && !w.window().is_fullscreen()
}

/// 바꾼 창이 자리잡을 때까지 화면을 돌린다.
fn settle() -> Result<(), slint::PlatformError> {
    slint::Timer::single_shot(SETTLE * 2, || {
        let _ = slint::quit_event_loop();
    });
    slint::run_event_loop_until_quit()
}

impl Visit {
    pub fn start(w: &AppWindow, full: bool) -> Self {
        trace(w);
        w.set_call_phase("in-call".into());
        crate::call::upsert_peer(w, "시험", "", true);
        w.set_remote_sharing(true);
        let before = Rc::new(Cell::new(None));
        let (weak, seen) = (w.as_weak(), before.clone());
        slint::Timer::single_shot(SETTLE, move || {
            if let Some(w) = weak.upgrade() {
                fit_the_monitor(&w);
            }
            // 창이 늦게 떠도 크기를 바꾼 다음에 들어가도록 이어서 센다.
            slint::Timer::single_shot(SETTLE, move || {
                if let Some(w) = weak.upgrade() {
                    seen.set(frame(&w));
                    if full {
                        w.invoke_open_full();
                    }
                }
            });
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
        settle()?;
        let (after, left) = (frame(w), is_out(w));
        // 화면이 도는 중에 바꿔야 새 크기를 듣는다.
        let weak = w.as_weak();
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(w) = weak.upgrade() {
                w.window().set_maximized(true);
            }
        });
        settle()?;
        let largest = frame(w);
        w.invoke_open_full();
        settle()?;
        w.invoke_close_full();
        settle()?;
        let maximized = [largest, frame(w)];
        w.invoke_open_full();
        settle()?;
        let again = w.get_full_view();
        w.window().with_winit_window(|win| win.set_fullscreen(None));
        settle()?;
        Ok(Visited {
            monitor: monitor.flatten(),
            before: self.before.get(),
            during: (size.width, size.height),
            after,
            entered,
            buttons_hidden,
            left,
            maximized,
            after_system: frame(w),
            followed_the_system: again && is_out(w),
        })
    }
}

#[cfg(test)]
mod tests;
