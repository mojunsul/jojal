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

use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Weak};

use crate::AppWindow;

/// 앱 ID. Mac의 번들 ID(packaging/mac/Info.plist)와 같다. 알림 설정이 이 ID에 붙으므로 바꾸지 않는다.
#[cfg(any(windows, test))]
const APP_ID: &str = "io.github.mojunsul.jojal";

/// 앱을 켤 때 한 번 부른다. 알림을 띄울 준비를 한다 (Mac은 처음 한 번 허용할지 묻는다).
pub fn prepare(window: &AppWindow) {
    let weak = window.as_weak();
    os::prepare(move || {
        let _ = weak.upgrade_in_event_loop(|w| bring_to_front(&w));
    });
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
    /// 앱을 보고 있거나 전화 창이 떠 있어서 이미 보인다
    SoundOnly,
}

fn style(seen: bool) -> Style {
    if seen {
        Style::SoundOnly
    } else {
        Style::Banner
    }
}

/// 창에 포커스가 있는지. 창이 아직 없으면 `false`.
pub fn is_focused(window: &AppWindow) -> bool {
    window
        .window()
        .with_winit_window(|w| w.has_focus())
        .unwrap_or(false)
}

/// 알림을 띄운다. 오래 걸릴 수 있어 따로 도는 스레드에서 한다. 바로 돌아온다.
pub fn show(window: &Weak<AppWindow>, title: impl Into<String>, body: impl Into<String>) {
    show_unless(window, title, body, || false);
}

/// 전화를 알린다. 작은 창([`crate::toast`])이 떠 있으면 시스템 알림은 겹치지 않게 소리만 낸다.
pub fn ring(window: &Weak<AppWindow>, name: &str) {
    let title = format!("{name} 님의 전화");
    show_unless(
        window,
        title,
        "Jojal에서 받을 수 있어요",
        crate::toast::is_open,
    );
}

fn show_unless(
    window: &Weak<AppWindow>,
    title: impl Into<String>,
    body: impl Into<String>,
    seen: fn() -> bool,
) {
    let (title, body) = (title.into(), body.into());
    let _ = window.upgrade_in_event_loop(move |w| {
        let style = style(is_focused(&w) || seen());
        std::thread::spawn(move || {
            if let Err(e) = deliver(&title, &body, style) {
                log::warn!("알림을 띄우지 못함: {e}");
            }
        });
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
    use crate::testing::{on_ui, pump, window};

    static SHOWN: Mutex<Vec<(String, String, Style)>> = Mutex::new(Vec::new());

    pub(super) fn record(title: &str, body: &str, style: Style) -> Result<(), String> {
        SHOWN
            .lock()
            .unwrap()
            .push((title.into(), body.into(), style));
        Ok(())
    }

    /// 이 알림을 띄웠는지. 화면 스레드에서 부른다. 다른 스레드에서 띄우므로 잠깐 기다려 본다.
    pub fn was_shown(title: &str, body: &str) -> bool {
        for _ in 0..2000 {
            pump();
            let shown = SHOWN.lock().unwrap();
            if shown.iter().any(|(t, b, _)| t == title && b == body) {
                return true;
            }
            drop(shown);
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// 이 제목으로 띄운 알림들의 제목과 내용. 제목이 비어 있으면 모두.
    pub fn shown(title: &str) -> Vec<(String, String)> {
        let all = SHOWN.lock().unwrap();
        all.iter()
            .filter(|(t, _, _)| title.is_empty() || t == title)
            .map(|(t, b, _)| (t.clone(), b.clone()))
            .collect()
    }

    #[test]
    fn a_call_makes_only_a_sound_when_its_window_is_up() {
        on_ui(|| {
            let w = window();
            let style_of = |title: &str| {
                assert!(was_shown(title, "Jojal에서 받을 수 있어요"));
                let shown = SHOWN.lock().unwrap();
                shown.iter().rfind(|(t, _, _)| t == title).unwrap().2
            };
            ring(&w.as_weak(), "창없음");
            assert_eq!(style_of("창없음 님의 전화"), Style::Banner);
            crate::toast::tests::ring_once(&w);
            ring(&w.as_weak(), "창있음");
            assert_eq!(style_of("창있음 님의 전화"), Style::SoundOnly);
            crate::toast::close();
        });
    }

    #[test]
    fn shown_as_a_banner_unless_the_window_has_focus() {
        on_ui(|| {
            // 시험 창은 화면에 없으므로 포커스도 없다
            let w = window();
            show(&w.as_weak(), "제목", String::from("내용"));
            assert!(was_shown("제목", "내용"));
            let shown = SHOWN.lock().unwrap();
            let (_, _, how) = shown.iter().find(|(t, ..)| t == "제목").unwrap();
            assert_eq!(*how, Style::Banner);
        });
        assert_eq!(style(true), Style::SoundOnly);
        assert_eq!(style(false), Style::Banner);
    }

    #[test]
    fn same_id_as_the_mac_bundle() {
        let plist = include_str!("../../../packaging/mac/Info.plist");
        assert!(plist.contains(&format!("<string>{APP_ID}</string>")));
    }
}
