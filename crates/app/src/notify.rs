//! 운영체제 알림 (전화, 친구 요청). 앱 창이 뒤에 있어도 알 수 있게 Jojal 이름과 아이콘으로 띄운다.
//!
//! 앱 안의 알림 줄이 기본이고, 이것은 거드는 것이다. 그래서 띄우지 못해도 기록만 남긴다.
//! 창에 포커스가 있으면 앱 안 알림이 보이므로 소리만 낸다.

#[cfg(target_os = "linux")]
#[path = "notify/linux.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "notify/mac.rs"]
mod os;
#[cfg(target_os = "windows")]
#[path = "notify/windows.rs"]
mod os;

use std::sync::atomic::{AtomicBool, Ordering};

use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::ComponentHandle;

use crate::AppWindow;

/// 앱 ID. Mac의 번들 ID(packaging/mac/Info.plist)와 같다. 알림 설정이 이 ID에 붙으므로 바꾸지 않는다.
#[cfg(any(windows, test))]
const APP_ID: &str = "io.github.mojunsul.jojal";

/// 앱 창에 포커스가 있는지
static FOCUSED: AtomicBool = AtomicBool::new(false);

/// 앱을 켤 때 한 번 부른다. 알림을 띄울 준비를 하고(Mac은 허용할지 묻고), 창이 앞에 있는지 지켜본다.
pub fn prepare(window: &AppWindow) {
    window.window().on_winit_window_event(|_, event| {
        watch_focus(event);
        EventResult::Propagate
    });
    let weak = window.as_weak();
    os::prepare(move || {
        let _ = weak.upgrade_in_event_loop(|w| bring_to_front(&w));
    });
}

fn watch_focus(event: &WindowEvent) {
    if let WindowEvent::Focused(focused) = event {
        FOCUSED.store(*focused, Ordering::Relaxed);
    }
}

/// 알림을 눌렀을 때: 최소화돼 있으면 펴고 앞으로 가져온다.
fn bring_to_front(window: &AppWindow) {
    window.window().with_winit_window(|w| {
        w.set_minimized(false);
        w.focus_window();
    });
}

/// 알림을 어떻게 알릴지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Banner,
    /// 앱을 보고 있어서 앱 안 알림이 보인다
    SoundOnly,
}

fn style() -> Style {
    if FOCUSED.load(Ordering::Relaxed) {
        Style::SoundOnly
    } else {
        Style::Banner
    }
}

/// 알림을 띄운다. 오래 걸릴 수 있어 따로 도는 스레드에서 한다. 바로 돌아온다.
pub fn show(title: impl Into<String>, body: impl Into<String>) {
    let (title, body, style) = (title.into(), body.into(), style());
    std::thread::spawn(move || {
        if let Err(e) = deliver(&title, &body, style) {
            log::warn!("알림을 띄우지 못함: {e}");
        }
    });
}

#[cfg(not(test))]
use os::send as deliver;
/// 시험을 돌리는 컴퓨터에 알림이 뜨지 않게, 시험에서는 적어 두기만 한다.
#[cfg(test)]
use tests::record as deliver;

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;

    static SHOWN: Mutex<Vec<(String, String, Style)>> = Mutex::new(Vec::new());

    pub(super) fn record(title: &str, body: &str, style: Style) -> Result<(), String> {
        SHOWN
            .lock()
            .unwrap()
            .push((title.into(), body.into(), style));
        Ok(())
    }

    fn style_of(title: &str, body: &str) -> Option<Style> {
        for _ in 0..2000 {
            let shown = SHOWN.lock().unwrap();
            if let Some(found) = shown.iter().find(|(t, b, _)| t == title && b == body) {
                return Some(found.2);
            }
            drop(shown);
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    /// 이 알림을 띄웠는지. 다른 스레드에서 띄우므로 잠깐 기다려 본다.
    pub fn was_shown(title: &str, body: &str) -> bool {
        style_of(title, body).is_some()
    }

    #[test]
    fn only_a_sound_while_looking_at_the_app() {
        show("켠 직후", String::from("내용"));
        assert_eq!(style_of("켠 직후", "내용"), Some(Style::Banner));

        watch_focus(&WindowEvent::Focused(true));
        // 포커스와 상관없는 일은 바꾸지 않는다
        watch_focus(&WindowEvent::RedrawRequested);
        show("보는 중", "");
        watch_focus(&WindowEvent::Focused(false));
        show("뒤에 있음", "");

        assert_eq!(style_of("보는 중", ""), Some(Style::SoundOnly));
        assert_eq!(style_of("뒤에 있음", ""), Some(Style::Banner));
    }

    #[test]
    fn same_id_as_the_mac_bundle() {
        let plist = include_str!("../../../packaging/mac/Info.plist");
        assert!(plist.contains(&format!("<string>{APP_ID}</string>")));
    }
}
