//! 사람마다 색이 다른 참새 그림. 색과 모양은 확정한 디자인(이슈 #62)의 것이다.
//!
//! 그림은 SVG 글로 만들어 Slint에 넘기고, 같은 그림은 한 번만 만들어 다시 쓴다.

use std::cell::RefCell;
use std::collections::HashMap;

use slint::{ComponentHandle, Global, Image};

use crate::Birds;

/// 깃털 색: 정수리, 날개, 머리 그림의 바탕. 0번은 나, 1번부터는 친구.
const FEATHERS: [[&str; 3]; 11] = [
    ["#33383A", "#1F2324", "#D9DEDC"],
    ["#7A4528", "#5B3019", "#CFE0D6"],
    ["#46617A", "#304659", "#D6E0E8"],
    ["#6A7034", "#4C5122", "#E2E6CD"],
    ["#8A4A5C", "#673341", "#ECD9DE"],
    ["#2E6B67", "#1E4D4A", "#CFE3E0"],
    ["#A06E22", "#784F12", "#EFE2C8"],
    ["#7C5A86", "#5B3F64", "#E6DBEA"],
    ["#A24F31", "#7B381F", "#F0DACF"],
    ["#5A5560", "#413C46", "#DEDCE2"],
    ["#6B6B70", "#505055", "#E0E0E2"],
];
const FRIEND_COLORS: usize = FEATHERS.len() - 1;

/// 부리, 눈, 뺨 점
const INK: &str = "#1E1714";
/// 뺨과 배
const CREAM: &str = "#FBF6EE";

fn feathers(bird: i32) -> [&'static str; 3] {
    usize::try_from(bird)
        .ok()
        .and_then(|i| FEATHERS.get(i))
        .copied()
        .unwrap_or(FEATHERS[1])
}

/// 친구들의 새 번호를 정한다. `tags`는 친구로 추가한 순서다.
///
/// 태그로 먼저 고르고, 앞 친구가 이미 쓰는 색이면 다음 색으로 넘어간다. 그래서 열 명까지는 겹치지 않고,
/// 나중에 추가한 친구 때문에 먼저 있던 친구의 색이 바뀌지 않는다.
pub fn assign(tags: &[String]) -> Vec<i32> {
    let mut used = [0usize; FRIEND_COLORS];
    tags.iter()
        .map(|tag| {
            let first = tag
                .bytes()
                .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b.into()))
                as usize;
            let least = used.iter().copied().min().unwrap_or(0);
            let pick = (0..FRIEND_COLORS)
                .map(|i| (first + i) % FRIEND_COLORS)
                .find(|&i| used[i] == least)
                .unwrap_or(0);
            used[pick] += 1;
            pick as i32 + 1
        })
        .collect()
}

/// 새 머리. `off`면 눈 감은 회색 새.
fn head_svg(bird: i32, off: bool, dark: bool) -> String {
    let [cap, _, back] = feathers(bird);
    let (cap, back, cheek, ink) = match (off, dark) {
        (false, _) => (cap, back, CREAM, INK),
        (true, false) => ("#B1B1B3", "#DEDEE0", "#F5F5F6", "#838386"),
        (true, true) => ("#5F5F61", "#38383A", "#89898B", "#2B2B2D"),
    };
    let eye = if off {
        format!(
            r#"<path d="M284 236Q316 262 348 236" fill="none" stroke="{ink}" stroke-width="18" stroke-linecap="round"/>"#
        )
    } else {
        format!(r#"<circle cx="322" cy="234" r="34" fill="{ink}"/>"#)
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512"><clipPath id="c"><circle cx="256" cy="256" r="256"/></clipPath><g clip-path="url(#c)"><rect width="512" height="512" fill="{back}"/><circle cx="196" cy="322" r="236" fill="{cheek}"/><path d="M-44 322A239 239 0 0 1 434 298C356 276 262 276 188 304 116 332 44 376-30 420Z" fill="{cap}"/><path d="M424 246 500 300 428 352C436 320 436 280 424 246Z" fill="{ink}"/>{eye}<ellipse cx="222" cy="394" rx="62" ry="54" fill="{ink}"/></g></svg>"#
    )
}

/// 색을 `by`배 밝게 한다.
fn brighter(color: &str, by: f32) -> String {
    let part = |i: usize| {
        let v = u8::from_str_radix(&color[i..i + 2], 16).unwrap_or(0);
        (f32::from(v) * by).min(255.0) as u8
    };
    format!("#{:02X}{:02X}{:02X}", part(1), part(3), part(5))
}

/// 줄에 앉은 새. 발끝이 그림의 아래 가장자리에 닿는다.
/// `night`면 숯색 바탕에 묻히지 않게 깃털, 부리, 다리를 밝게 한다.
fn perch_svg(bird: i32, night: bool) -> String {
    let [cap, wing, _] = feathers(bird);
    // 내 새는 거의 검정이라 더 밝혀야 보인다.
    let by = match (night, bird) {
        (false, _) => 1.0,
        (true, 0) => 1.9,
        (true, _) => 1.3,
    };
    let (cap, wing) = (brighter(cap, by), brighter(wing, by));
    let (beak, leg) = if night {
        ("#D2A878", "#A8978A")
    } else {
        (INK, "#4B403A")
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="122" viewBox="0 0 120 122"><path d="M30 88 5 113 16 120 44 104Z" fill="{wing}"/><path d="M52 106V121M66 106V121" stroke="{leg}" stroke-width="3" stroke-linecap="round"/><clipPath id="c"><path d="M19 80C17 48 36 18 66 17 90 16 103 34 101 58 99 90 82 111 55 111 35 111 21 100 19 80Z"/></clipPath><g clip-path="url(#c)"><rect width="120" height="122" fill="{CREAM}"/><path d="M120 51H101.5C89 48 75 50 63 57 46 67 37 86 36 106L34 122H0V0H120Z" fill="{cap}"/></g><path d="M27 76C35 64 52 68 60 82 56 98 42 106 29 100 25 92 25 84 27 76Z" fill="{wing}"/><path d="M100 45 116 53 99 61C101.5 56 101.5 50 100 45Z" fill="{beak}"/><circle cx="84" cy="42" r="4.6" fill="{INK}"/><ellipse cx="75" cy="70" rx="8.5" ry="7.5" fill="{INK}"/></svg>"##
    )
}

thread_local! {
    /// 만들어 둔 그림 (화면 스레드 전용). 많아야 수십 개다.
    static DRAWN: RefCell<HashMap<String, Image>> = RefCell::default();
}

fn draw(svg: String) -> Image {
    DRAWN.with(|d| {
        d.borrow_mut()
            .entry(svg)
            .or_insert_with_key(|svg| {
                Image::load_from_svg_data(svg.as_bytes()).unwrap_or_else(|e| {
                    log::warn!("새 그림을 만들지 못함: {e}");
                    Image::default()
                })
            })
            .clone()
    })
}

/// 창이 새 그림을 쓸 수 있게 잇는다. 창을 만들면 바로 부른다.
pub fn wire<'a, W: ComponentHandle>(window: &'a W)
where
    Birds<'a>: Global<'a, W>,
{
    let birds = Birds::get(window);
    birds.on_head(|bird, off, dark| draw(head_svg(bird, off, dark)));
    birds.on_perch(|bird, night| draw(perch_svg(bird, night)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::on_ui;

    fn tags(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("T{i}K-9QX{}", i * 7)).collect()
    }

    #[test]
    fn ten_friends_have_ten_colors() {
        let mut birds = assign(&tags(10));
        assert!(!birds.contains(&0), "내 색은 친구가 쓰지 않는다");
        birds.sort();
        assert_eq!(birds, (1..=10).collect::<Vec<_>>());
        // 열한 번째부터는 가장 적게 쓴 색을 다시 쓴다
        let many = assign(&tags(20));
        for b in 1..=10 {
            assert_eq!(many.iter().filter(|x| **x == b).count(), 2, "{b}번");
        }
    }

    #[test]
    fn a_new_friend_does_not_change_the_others() {
        let all = tags(12);
        let birds = assign(&all);
        for n in 0..12 {
            assert_eq!(assign(&all[..n]), birds[..n], "{n}명일 때");
        }
        // 태그가 다르면 처음 고르는 색도 다르다 (모두 1번부터 시작하지 않는다)
        let first: std::collections::HashSet<_> = all
            .iter()
            .map(|t| assign(std::slice::from_ref(t))[0])
            .collect();
        assert!(first.len() > 3, "{first:?}");
    }

    #[test]
    fn every_bird_can_be_drawn_and_is_drawn_once() {
        on_ui(|| {
            for bird in -1..=12 {
                for svg in [
                    head_svg(bird, false, false),
                    head_svg(bird, true, false),
                    head_svg(bird, true, true),
                ] {
                    assert_eq!(draw(svg).size(), (512, 512).into());
                }
                for night in [false, true] {
                    assert_eq!(draw(perch_svg(bird, night)).size(), (120, 122).into());
                }
            }
            DRAWN.with(|d| {
                let before = d.borrow().len();
                draw(head_svg(3, false, true));
                draw(head_svg(3, false, false));
                assert_eq!(
                    d.borrow().len(),
                    before,
                    "밝기와 상관없는 그림은 하나만 만든다"
                );
            });
        });
    }

    /// 숯색 바탕에서는 새와 다리가 묻히지 않게 밝게 그린다. 초록 바탕과 밝은 화면에서는 그대로다 (이슈 #192).
    #[test]
    fn birds_stand_out_on_charcoal() {
        let light = |c: &str| {
            let part = |i: usize| {
                let v = f64::from(u8::from_str_radix(&c[i..i + 2], 16).unwrap()) / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * part(0) + 0.7152 * part(2) + 0.0722 * part(4)
        };
        let ground = light("1B1B1C") + 0.05;
        for bird in 0..=10 {
            let svg = perch_svg(bird, true);
            // 배와 눈은 새 안에 있으므로 뺀다: 날개(꼬리), 다리, 정수리, 부리
            let colors: Vec<&str> = svg.split("=\"#").skip(1).map(|c| &c[..6]).collect();
            for (i, least) in [(0, 1.6), (1, 3.0), (3, 3.0), (5, 3.0)] {
                let c = (light(colors[i]) + 0.05) / ground;
                assert!(c >= least, "{bird}번 #{}: {c:.2}", colors[i]);
            }
            let plain = perch_svg(bird, false);
            assert!(plain.contains(FEATHERS[bird as usize][0]) && plain.contains(INK));
        }
    }

    #[test]
    fn friends_who_are_off_are_gray_with_closed_eyes() {
        for dark in [false, true] {
            let off = head_svg(4, true, dark);
            assert!(!off.contains(FEATHERS[4][0]) && !off.contains("cx=\"322\""));
            assert_eq!(off, head_svg(7, true, dark), "꺼진 친구는 모두 같은 회색");
            assert!(head_svg(4, false, dark).contains(FEATHERS[4][0]));
        }
        assert_ne!(head_svg(4, true, false), head_svg(4, true, true));
        // 회색 새에는 초록기가 없다 (이슈 #190, #194)
        let both = [false, true].map(|dark| head_svg(4, true, dark)).concat();
        for color in both.split("=\"#").skip(1) {
            let part = |i: usize| i32::from_str_radix(&color[i..i + 2], 16).unwrap();
            let (r, g, b) = (part(0), part(2), part(4));
            let spread = r.max(g).max(b) - r.min(g).min(b);
            assert!(spread <= 4, "#{}", &color[..6]);
        }
    }
}
