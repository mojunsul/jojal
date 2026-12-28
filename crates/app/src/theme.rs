//! 테마 고르기: 시스템을 따라가거나, 라이트나 다크로 둔다 (이슈 #187).
//!
//! 색을 고르는 일은 `ui/theme.slint`가 한다. 여기서는 고른 것을 기억하고 다른 창에 알린다.

use std::path::Path;

use slint::Global;

use crate::settings::{AppSettings, ThemeChoice};
use crate::{toast, AppWindow, Theme, ThemeMode};

impl From<ThemeChoice> for ThemeMode {
    fn from(choice: ThemeChoice) -> Self {
        match choice {
            ThemeChoice::System => Self::System,
            ThemeChoice::Light => Self::Light,
            ThemeChoice::Dark => Self::Dark,
        }
    }
}

impl From<ThemeMode> for ThemeChoice {
    fn from(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::System => Self::System,
            ThemeMode::Light => Self::Light,
            ThemeMode::Dark => Self::Dark,
        }
    }
}

/// 저장해 둔 테마로 시작하고, 설정에서 고르면 바로 저장한다.
pub fn wire(window: &AppWindow, saved: ThemeChoice, dir: &Path) {
    Theme::get(window).set_mode(saved.into());
    let dir = dir.to_path_buf();
    window.on_theme_picked(move |mode| {
        toast::set_theme(mode);
        AppSettings {
            theme: mode.into(),
            ..AppSettings::load(&dir)
        }
        .save(&dir);
    });
    #[cfg(target_os = "macos")]
    window_buttons(window);
}

/// Mac의 창 단추는 운영체제가 그린다. 앱만 밝거나 어두우면 뒤에 있을 때 단추가 바탕에 묻혀서, 창의 밝기도 맞춘다.
#[cfg(target_os = "macos")]
fn window_buttons(window: &AppWindow) {
    use slint::language::ColorScheme;
    use slint::winit_030::{winit::window::Theme as Look, WinitWindowAccessor};
    use slint::ComponentHandle;

    fn paint(window: &AppWindow, forced: ColorScheme) {
        window.window().with_winit_window(|win| {
            win.set_theme(match forced {
                ColorScheme::Dark => Some(Look::Dark),
                ColorScheme::Light => Some(Look::Light),
                _ => None,
            })
        });
    }

    let weak = window.as_weak();
    window.on_theme_forced(move |forced| {
        if let Some(w) = weak.upgrade() {
            paint(&w, forced);
        }
    });
    // 저장해 둔 테마는 창이 생기기 전에 정해지므로, 생긴 다음에 한 번 맞춘다.
    let weak = window.as_weak();
    let _ = slint::spawn_local(async move {
        let Some(w) = weak.upgrade() else { return };
        if w.window().winit_window().await.is_ok() {
            paint(&w, Theme::get(&w).get_forced());
        }
    });
}

#[cfg(test)]
mod tests {
    use i_slint_backend_testing::AccessibleRole;
    use i_slint_core::items::ColorScheme;
    use i_slint_core::window::WindowInner;
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    use slint::{Color, ComponentHandle, Global};

    use super::*;
    use crate::settings::AppSettings;
    use crate::testing::{find, on_ui, pump, window, TempDir};
    use crate::{Palette, Theme};

    const NAMES: [&str; 3] = ["시스템", "라이트", "다크"];

    /// 운영체제가 밝은지 어두운지 바꾼다.
    fn system(w: &AppWindow, scheme: ColorScheme) {
        WindowInner::from_pub(w.window())
            .context()
            .set_color_scheme(scheme);
        pump();
    }

    /// 저장한 설정으로 켠 앱.
    fn open(dir: &Path) -> AppWindow {
        let w = window();
        wire(&w, AppSettings::load(dir).theme, dir);
        system(&w, ColorScheme::Light);
        w
    }

    fn pick(w: &AppWindow, name: &str) {
        w.set_show_settings(true);
        find(w, name).mock_single_click(PointerEventButton::Left);
        pump();
        w.set_show_settings(false);
    }

    fn chosen(w: &AppWindow) -> Vec<&'static str> {
        w.set_show_settings(true);
        let on = |n: &&str| find(w, n).accessible_checked() == Some(true);
        let names = NAMES.into_iter().filter(on).collect();
        w.set_show_settings(false);
        names
    }

    /// 앱이 그리는 색과, 스크롤 막대처럼 Slint가 그리는 것의 색이 어두운지. 둘은 늘 같아야 한다.
    fn dark(w: &AppWindow) -> bool {
        let deep = |c: Color| c.red() < 0x80;
        let ours = Theme::get(w).get_dark();
        assert_eq!(deep(Theme::get(w).get_win()), ours, "바탕색");
        let theirs = deep(Palette::get(w).get_background().color());
        assert_eq!(theirs, ours, "스크롤 막대");
        ours
    }

    #[test]
    fn follows_the_system_until_one_is_picked() {
        on_ui(|| {
            let dir = TempDir::new();
            let w = open(&dir.0);
            assert_eq!(chosen(&w), ["시스템"]);
            assert!(!dark(&w));
            system(&w, ColorScheme::Dark);
            assert!(dark(&w));
            system(&w, ColorScheme::Light);
            assert!(!dark(&w));

            pick(&w, "다크");
            assert_eq!(chosen(&w), ["다크"]);
            assert!(dark(&w));
            pick(&w, "라이트");
            assert_eq!(chosen(&w), ["라이트"]);
            assert!(!dark(&w));
            system(&w, ColorScheme::Dark);
            assert!(!dark(&w), "고른 다음에는 운영체제를 따르지 않는다");

            // 라이트로 둔 사이에 운영체제가 어두워졌다. 돌리면 지금 것을 따르고, 그 뒤에도 계속 따른다.
            pick(&w, "시스템");
            assert_eq!(chosen(&w), ["시스템"]);
            assert!(dark(&w));
            system(&w, ColorScheme::Light);
            assert!(!dark(&w));
        });
    }

    #[test]
    fn the_choice_is_there_after_a_restart() {
        on_ui(|| {
            let dir = TempDir::new();
            AppSettings {
                microphone: "마이크 나".into(),
                speaker: "스피커 가".into(),
                tone_mode: true,
                ..AppSettings::default()
            }
            .save(&dir.0);
            for (name, theme, is_dark) in [
                ("다크", ThemeChoice::Dark, true),
                ("라이트", ThemeChoice::Light, false),
                ("시스템", ThemeChoice::System, false),
            ] {
                pick(&open(&dir.0), name);
                let saved = AppSettings::load(&dir.0);
                assert_eq!(saved.theme, theme);
                assert_eq!(saved.microphone, "마이크 나", "소리 장치는 그대로");
                assert_eq!(
                    (saved.speaker.as_str(), saved.tone_mode),
                    ("스피커 가", true)
                );
                let again = open(&dir.0);
                assert_eq!(chosen(&again), [name]);
                assert_eq!(dark(&again), is_dark);
            }
        });
    }

    #[test]
    fn a_call_goes_on_when_the_theme_changes() {
        on_ui(|| {
            let dir = TempDir::new();
            let w = open(&dir.0);
            w.on_hang_up(|| panic!("끊으면 안 된다"));
            w.set_call_phase("in-call".into());
            pump();
            let size = w.window().size();
            let open = (w.get_chat_open(), w.get_list_open());
            for name in ["다크", "라이트", "시스템"] {
                pick(&w, name);
                assert_eq!(w.get_call_phase(), "in-call");
                assert_eq!((w.get_chat_open(), w.get_list_open()), open);
                assert_eq!(w.window().size(), size);
            }
        });
    }

    #[test]
    fn a_shared_screen_is_dark_in_every_theme() {
        on_ui(|| {
            let dir = TempDir::new();
            let w = open(&dir.0);
            w.set_call_phase("in-call".into());
            for (name, after) in [("라이트", false), ("시스템", false), ("다크", true)] {
                pick(&w, name);
                w.set_remote_sharing(true);
                pump();
                assert!(dark(&w), "{name}: 보는 동안");
                assert_eq!(chosen(&w), [name], "고른 것은 그대로 보인다");
                w.set_remote_sharing(false);
                pump();
                assert_eq!(dark(&w), after, "{name}: 다 본 뒤");
            }
        });
    }

    #[test]
    fn the_call_window_uses_the_same_theme() {
        on_ui(|| {
            let dir = TempDir::new();
            let w = open(&dir.0);
            pick(&w, "다크");
            crate::toast::tests::ring_once(&w);
            let is_dark = || crate::toast::tests::with_open(|t| Theme::get(t).get_dark());
            assert!(is_dark(), "뜰 때");
            pick(&w, "라이트");
            assert!(!is_dark(), "떠 있는 동안 바꿔도");
            system(&w, ColorScheme::Dark);
            assert!(!is_dark());
            pick(&w, "시스템");
            assert!(is_dark());
            crate::toast::close();
        });
    }

    #[test]
    fn arrow_keys_pick_and_a_reader_knows_which() {
        on_ui(|| {
            let dir = TempDir::new();
            let w = open(&dir.0);
            w.show().unwrap();
            w.set_show_settings(true);
            pump();
            let press = |key: Key| {
                let text: slint::SharedString = key.into();
                w.window()
                    .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                w.window().dispatch_event(WindowEvent::KeyReleased { text });
                pump();
            };
            let on = || -> Vec<_> {
                NAMES
                    .into_iter()
                    .filter(|n| find(&w, n).accessible_checked() == Some(true))
                    .collect()
            };
            let group = find(&w, "테마");
            assert_eq!(group.accessible_role(), Some(AccessibleRole::RadioGroup));
            for n in NAMES {
                let role = find(&w, n).accessible_role();
                assert_eq!(role, Some(AccessibleRole::RadioButton));
            }
            // 닉네임 칸의 다음다음 안에 테마가 있다 (바꾸기 단추는 꺼져 있을 수 있다)
            for _ in 0..3 {
                press(Key::Tab);
                press(Key::RightArrow);
                if on() != ["시스템"] {
                    break;
                }
            }
            assert_eq!(on(), ["라이트"]);
            press(Key::RightArrow);
            assert_eq!(on(), ["다크"]);
            press(Key::RightArrow);
            assert_eq!(on(), ["다크"], "끝에서 멈춘다");
            press(Key::LeftArrow);
            assert_eq!(on(), ["라이트"]);
            assert_eq!(AppSettings::load(&dir.0).theme, ThemeChoice::Light);
            find(&w, "다크").invoke_accessible_default_action();
            pump();
            assert_eq!(on(), ["다크"]);
            w.hide().unwrap();
        });
    }
}
