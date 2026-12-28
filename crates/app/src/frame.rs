//! 창 폭 맞추기: 평소에는 친구 목록만 한 폭, 통화하면 옆으로 넓어진다 (이슈 #175).

use std::cell::RefCell;
use std::rc::Rc;

use slint::winit_030::WinitWindowAccessor;
use slint::{CloseRequestResponse, ComponentHandle, LogicalPosition, LogicalSize};

use crate::{toast, AppWindow, Chrome};

/// 처음 통화할 때의 창 폭.
const CALL_WIDTH: f32 = 974.0;

/// 평소 창의 크기 (`app.slint`의 처음 크기와 같다).
const LIST_WIDTH: f32 = 292.0;
const HEIGHT: f32 = 656.0;

/// 창이나 모니터의 가로 자리 (모니터 배율을 나눈 값).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    x: f32,
    width: f32,
}

/// 넓히기 전 폭과 지난 통화 때의 폭을 기억한다.
#[derive(Debug, Default)]
struct Widths {
    /// 넓히기 전 자리와, 넓히면서 옮긴 자리
    before: Option<(Span, f32)>,
    call: Option<f32>,
}

impl Widths {
    /// 통화가 시작됨: 새 자리를 정한다. 오른쪽이 모자라면 왼쪽으로 옮긴다.
    fn widen(&mut self, now: Span, screen: Option<Span>) -> Span {
        let mut width = self.call.unwrap_or(CALL_WIDTH).max(now.width);
        let mut x = now.x;
        if let Some(s) = screen {
            width = width.min(s.width).max(now.width);
            x = x.min(s.x + s.width - width).max(s.x);
        }
        // 이미 화면 밖에 걸쳐 둔 창은 더 밀어내지 않는다.
        if width == now.width {
            x = now.x;
        }
        self.before = Some((now, x));
        Span { x, width }
    }

    /// 통화가 끝남: 넓히기 전으로 돌아간다. 그사이 창을 옮겼으면 옮긴 자리에 둔다.
    fn narrow(&mut self, now: Span) -> Option<Span> {
        let (before, moved_to) = self.before.take()?;
        self.call = Some(now.width);
        let stayed = (now.x - moved_to).abs() < 2.0;
        Some(Span {
            x: if stayed { before.x } else { now.x },
            width: before.width,
        })
    }
}

/// 창 폭과 창 단추를 잇는다. 창을 만들면 바로 부른다.
pub fn wire(window: &AppWindow) {
    let widths = Rc::new(RefCell::new(Widths::default()));
    let weak = window.as_weak();
    window.on_fit_window(move |expanded| {
        if let Some(w) = weak.upgrade() {
            fit(&w, &mut widths.borrow_mut(), expanded);
        }
    });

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

fn fit(w: &AppWindow, widths: &mut Widths, expanded: bool) {
    let window = w.window();
    // 최대로 키웠거나 전체 화면이면 폭은 그대로 둔다. 그때 넓힌 것이 없으니 끝날 때도 줄이지 않는다.
    if window.is_maximized() || window.is_fullscreen() {
        return;
    }
    let scale = window.scale_factor();
    let position = window.position().to_logical(scale);
    let mut size = window.size().to_logical(scale);
    // 아직 화면에 나오지 않은 창은 크기가 0이다. 처음 뜰 크기로 센다.
    if size.width < 1.0 || size.height < 1.0 {
        size = LogicalSize::new(LIST_WIDTH, HEIGHT);
    }
    let now = Span {
        x: position.x,
        width: size.width,
    };
    let next = if expanded {
        let screen = window.with_winit_window(|win| {
            let m = win.current_monitor()?;
            let at = m.position().to_logical::<f32>(m.scale_factor());
            let size = m.size().to_logical::<f32>(m.scale_factor());
            Some(Span {
                x: at.x,
                width: size.width,
            })
        });
        Some(widths.widen(now, screen.flatten()))
    } else {
        widths.narrow(now)
    };
    let Some(next) = next else { return };
    if next.x != now.x {
        window.set_position(LogicalPosition::new(next.x, position.y));
    }
    if next.width != now.width {
        window.set_size(LogicalSize::new(next.width, size.height));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{on_ui, pump, window};

    fn span(x: f32, width: f32) -> Span {
        Span { x, width }
    }

    const SCREEN: Option<Span> = Some(Span {
        x: 0.0,
        width: 1440.0,
    });

    #[test]
    fn a_window_not_shown_yet_opens_at_full_height() {
        on_ui(|| {
            let w = AppWindow::new().unwrap();
            assert_eq!(w.window().size().height, 0);
            fit(&w, &mut Widths::default(), true);
            let size = w.window().size().to_logical(w.window().scale_factor());
            assert_eq!((size.width, size.height), (CALL_WIDTH, HEIGHT));
            assert_eq!(w.get_list_width(), LIST_WIDTH);
        });
    }

    #[test]
    fn a_call_widens_to_the_right_and_comes_back() {
        let mut w = Widths::default();
        assert_eq!(w.widen(span(100.0, 292.0), SCREEN), span(100.0, 974.0));
        assert_eq!(w.narrow(span(100.0, 974.0)), Some(span(100.0, 292.0)));
        assert_eq!(
            w.narrow(span(100.0, 292.0)),
            None,
            "넓힌 적이 없으면 그대로"
        );
    }

    #[test]
    fn a_window_at_the_right_edge_moves_left_and_comes_back() {
        let mut w = Widths::default();
        let wide = w.widen(span(1100.0, 292.0), SCREEN);
        assert_eq!(wide, span(1440.0 - 974.0, 974.0));
        assert_eq!(w.narrow(wide), Some(span(1100.0, 292.0)));
        // 통화 중에 옮긴 창은 옮긴 자리에 둔다
        w.widen(span(1100.0, 292.0), SCREEN);
        assert_eq!(w.narrow(span(20.0, 974.0)), Some(span(20.0, 292.0)));
        // 왼쪽 모니터 (자리가 음수)
        let left = Some(span(-1920.0, 1920.0));
        assert_eq!(w.widen(span(-300.0, 292.0), left), span(-974.0, 974.0));
        w.narrow(span(0.0, 974.0));
        // 화면이 통화 창보다 좁으면 화면 폭까지만
        let small = Some(span(0.0, 800.0));
        assert_eq!(w.widen(span(400.0, 292.0), small), span(0.0, 800.0));
    }

    #[test]
    fn the_last_call_width_is_used_again() {
        let mut w = Widths::default();
        w.widen(span(0.0, 292.0), SCREEN);
        w.narrow(span(0.0, 1200.0));
        assert_eq!(w.widen(span(0.0, 292.0), SCREEN).width, 1200.0);
        w.narrow(span(0.0, 800.0));
        assert_eq!(
            w.widen(span(0.0, 900.0), SCREEN),
            span(0.0, 900.0),
            "넓혀 둔 목록은 줄이지 않는다"
        );
        // 모니터를 몰라도 넓어진다
        w.narrow(span(0.0, 974.0));
        assert_eq!(w.widen(span(50.0, 292.0), None), span(50.0, 974.0));
    }

    #[test]
    fn the_window_follows_the_call() {
        on_ui(|| {
            let w = window();
            wire(&w);
            w.show().unwrap();
            let size = |w: &AppWindow| {
                pump();
                let s = w.window().size();
                (s.width, s.height)
            };
            assert_eq!(size(&w), (292, 656), "평소에는 목록만");
            w.set_call_phase("starting".into());
            assert_eq!(size(&w), (974, 656));
            w.set_call_phase("in-call".into());
            w.window().set_size(slint::LogicalSize::new(1100.0, 700.0));
            assert_eq!(size(&w), (1100, 700));
            w.set_call_phase("idle".into());
            assert_eq!(size(&w), (292, 700), "높이는 바꾼 그대로");
            w.set_video_on(true);
            assert_eq!(size(&w), (1100, 700), "바꾼 폭이 다음에도 이어진다");
            w.hide().unwrap();
        });
    }
}
