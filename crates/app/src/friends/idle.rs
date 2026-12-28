//! 통화하지 않을 때의 오른쪽 칸 시험: 켜져 있는 친구가 전깃줄에 앉는다 (이슈 #192).

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{Color, Global, LogicalPosition, LogicalSize};

use super::tests::friend;
use super::*;
use crate::testing::{find_all, key, log, on_ui, pump, shows, state, window};
use crate::{Theme, ThemeMode};

/// 이 친구들이 있는 창. `true`면 켜져 있다.
fn with(friends: &[(&str, bool)]) -> AppWindow {
    let w = window();
    show(&w, friends);
    w.show().unwrap();
    pump();
    w
}

fn show(w: &AppWindow, friends: &[(&str, bool)]) {
    let mut s = state(&key());
    s.friends = friends.iter().map(|(n, on)| friend(n, *on)).collect();
    render(w, &s, &CallView::default(), &[]);
    pump();
}

/// 줄에 앉은 새들의 이름과 자리.
fn perched(w: &AppWindow) -> Vec<(String, ElementHandle)> {
    let mut birds: Vec<_> = ElementQuery::from_root(w)
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all()
        .into_iter()
        .filter(|e| e.absolute_position().x > 292.0)
        .map(|e| (e.accessible_label().unwrap().to_string(), e))
        .collect();
    // 부품 안에 부품이 있으면 같은 것이 여러 번 나온다
    birds.sort_by(|(_, a), (_, b)| a.absolute_position().x.total_cmp(&b.absolute_position().x));
    birds.dedup_by_key(|(_, e)| e.absolute_position().x);
    birds
}

fn names(w: &AppWindow) -> Vec<String> {
    perched(w).into_iter().map(|(n, _)| n).collect()
}

fn point_at(w: &AppWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    w.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    pump();
}

#[test]
fn friends_who_are_on_sit_on_the_wire() {
    on_ui(|| {
        let w = with(&[("가온", true), ("나래", false), ("다솜", true)]);
        assert_eq!(names(&w), ["가온", "다솜"], "꺼진 친구는 없다");
        show(&w, &[("가온", false), ("나래", true), ("다솜", true)]);
        assert_eq!(names(&w), ["나래", "다솜"], "켜지고 꺼지면 바로 바뀐다");
        w.set_call_phase("in-call".into());
        pump();
        assert!(names(&w).is_empty(), "통화 중에는 통화하는 사람만");
        w.set_call_phase("idle".into());
        pump();
        assert_eq!(names(&w), ["나래", "다솜"]);
        w.hide().unwrap();
    });
}

#[test]
fn pointing_at_a_bird_shows_the_call_button() {
    on_ui(|| {
        let w = with(&[("가온", true), ("다솜", true)]);
        let (calls, call) = log::<String>();
        w.on_call_friend(move |n| call(n.into()));
        // 목록의 단추는 왼쪽에 있다
        let right = |w: &AppWindow, n: &str| -> Vec<ElementHandle> {
            find_all(w, &format!("{n} 통화"))
                .into_iter()
                .filter(|b| b.absolute_position().x > 292.0)
                .collect()
        };
        assert!(right(&w, "가온").is_empty(), "가리키기 전");
        let birds = perched(&w);
        let (at, size) = (birds[1].1.absolute_position(), birds[1].1.size());
        point_at(&w, at.x + size.width / 2.0, at.y + size.height / 2.0);
        assert!(right(&w, "가온").is_empty(), "다른 새");
        let button = right(&w, "다솜").remove(0);
        let (at, size) = (button.absolute_position(), button.size());
        point_at(&w, at.x + size.width / 2.0, at.y + size.height / 2.0);
        assert_eq!(right(&w, "다솜").len(), 1, "단추로 옮겨 가도 남는다");
        button.mock_single_click(PointerEventButton::Left);
        assert_eq!(*calls.borrow(), ["다솜"]);

        w.set_server_connected(false);
        right(&w, "다솜")[0].invoke_accessible_default_action();
        assert_eq!(calls.borrow().len(), 1, "서버가 끊긴 동안에는 못 건다");
        w.hide().unwrap();
    });
}

#[test]
fn birds_fit_in_any_window() {
    on_ui(|| {
        let all: Vec<_> = (0..12).map(|i| (format!("친구{i:02}"), true)).collect();
        for (width, height) in [(760.0, 420.0), (974.0, 656.0), (1920.0, 1080.0)] {
            for n in [1, 2, 5, 8, 12] {
                let some: Vec<_> = all[..n].iter().map(|(n, on)| (n.as_str(), *on)).collect();
                let w = with(&some);
                w.window().set_size(LogicalSize::new(width, height));
                pump();
                let birds = perched(&w);
                assert_eq!(
                    birds.len(),
                    n.min(8),
                    "많아도 여덟까지, 나머지는 목록에 있다"
                );
                let mut edge = 292.0;
                for (name, b) in &birds {
                    let (at, size) = (b.absolute_position(), b.size());
                    assert!(at.x >= edge - 0.01, "{name}: 겹침 ({width}, {n}명)");
                    edge = at.x + size.width;
                    assert!(size.width >= 40.0 && at.y >= 40.0, "{name}");
                    assert!(at.y + size.height <= height, "{name}: 아래로 넘침");
                }
                assert!(edge <= width + 0.01);
                w.hide().unwrap();
            }
        }
    });
}

#[test]
fn an_empty_wire_says_why() {
    on_ui(|| {
        let (none, off) = ("친구를 추가하면 여기에 앉아요", "켜져 있는 친구가 없어요");
        let w = with(&[]);
        assert!(shows(&w, none) && !shows(&w, off));
        show(&w, &[("가온", false)]);
        assert!(!shows(&w, none) && shows(&w, off));
        assert!(names(&w).is_empty(), "꺼진 친구는 앉지 않는다");
        show(&w, &[("가온", true)]);
        assert!(!shows(&w, none) && !shows(&w, off));

        // 서버에 닿지 않으면 누가 켜져 있는지 모르고, 닉네임을 정하기 전에는 친구를 추가할 수 없다
        show(&w, &[("가온", false)]);
        w.set_server_connected(false);
        pump();
        assert!(!shows(&w, off));
        w.set_server_connected(true);
        show(&w, &[]);
        w.set_nickname_chosen(false);
        pump();
        assert!(!shows(&w, none) && !shows(&w, off));
        w.hide().unwrap();
    });
}

#[test]
fn the_wire_before_a_call_has_no_green_behind_it() {
    on_ui(|| {
        let w = with(&[("가온", true)]);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            Theme::get(&w).set_mode(mode);
            pump();
            let px = w.window().take_snapshot().unwrap();
            // 줄과 새에서 먼 오른쪽 아래
            let p = px.as_slice()[(600 * px.width() + 900) as usize];
            let want = Theme::get(&w).get_win();
            assert_eq!(Color::from_rgb_u8(p.r, p.g, p.b), want, "{mode:?}");
        }
        w.hide().unwrap();
    });
}
