//! 절반 크기로 온 색을 픽셀마다 되살리는 방법 (이슈 #248).
//!
//! 영상은 밝기를 픽셀마다 보내지만 색은 2x2 픽셀에 하나씩만 보낸다. 사이를 이어서 늘리기만 하면 색 있는
//! 글자의 획은 흐려지고 둘레는 물든다. 밝기는 온전히 오므로, 가까운 색 칸 네 개에서 밝기와 색이 함께
//! 바뀌는 정도를 구해 픽셀의 밝기가 둘레와 다른 만큼 색도 옮긴다. 밝기가 그대로인 자리는 잇기만 한
//! 것과 같다. 그리는 일은 셰이더([`super::gl`])가 하고, 여기 있는 같은 식은 셰이더를 견줄 때 쓴다.

use jojal_core::video::{I420Buffer, VideoBuffer};

use super::scale::whole;

/// 밝기가 이만큼(제곱, 0~255 기준) 바뀌는 것은 압축 잡음으로 보고 색을 덜 옮긴다.
/// 1080p를 6Mbps와 10Mbps로 받은 그림에서 8부터 32까지는 점수가 거의 같았다.
pub const NOISE: f32 = 16.0;
/// 네 칸의 범위에서 이 비율만큼만 벗어날 수 있다. 가는 획의 원래 색은 칸의 평균보다 진해서
/// 넘게 둬야 한다. 절반만 넘게 하면 검은 바탕의 색 글자가 1점쯤 나빠졌다.
pub const SLACK: f32 = 1.0;

/// 프레임의 색을 바꾼다 (0~255).
pub fn colors(frame: &I420Buffer) -> Vec<[f32; 3]> {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let (y, stride) = (frame.data().0, frame.strides().0 as usize);
    let chroma = restored(frame);
    (0..h)
        .flat_map(|row| (0..w).map(move |x| (x, row)))
        .zip(chroma)
        .map(|((x, row), [u, v])| {
            let l = 1.164383 * (f32::from(y[row * stride + x]) - 16.0);
            let (u, v) = (u - 128.0, v - 128.0);
            [
                l + 1.596027 * v,
                l - 0.391762 * u - 0.812968 * v,
                l + 2.0 * u,
            ]
            .map(whole)
        })
        .collect()
}

/// 픽셀마다 되살린 색 U, V (0~255).
fn restored(frame: &I420Buffer) -> Vec<[f32; 2]> {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let (y, u, v) = frame.data();
    let (sy, su, sv) = frame.strides();
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    // 색 칸마다 U, V, 그 자리의 밝기 평균
    let cells: Vec<[f32; 3]> = (0..ch)
        .flat_map(|row| (0..cw).map(move |x| (x, row)))
        .map(|(x, row)| {
            let light = |dx: usize, dy: usize| {
                let (x, row) = ((2 * x + dx).min(w - 1), (2 * row + dy).min(h - 1));
                f32::from(y[row * sy as usize + x])
            };
            [
                f32::from(u[row * su as usize + x]),
                f32::from(v[row * sv as usize + x]),
                (light(0, 0) + light(1, 0) + light(0, 1) + light(1, 1)) / 4.0,
            ]
        })
        .collect();
    (0..h)
        .flat_map(|row| (0..w).map(move |x| (x, row)))
        .map(|(x, row)| {
            let cell = |dx: i32, dy: i32| {
                let at = |p: usize, d: i32, end: usize| (p as i32 / 2 + d).clamp(0, end as i32 - 1);
                cells[at(row, dy, ch) as usize * cw + at(x, dx, cw) as usize]
            };
            restore(f32::from(y[row * sy as usize + x]), (x % 2, row % 2), cell)
        })
        .collect()
}

/// 밝기가 `light`인 픽셀 하나의 색. `cell`은 이 픽셀이 든 칸에서 가로세로로 떨어진 칸의 값이다.
///
/// 아홉 칸을 보면 1~3점 더 낫지만 그래픽 카드가 네 배 더 바빴다.
fn restore(light: f32, odd: (usize, usize), cell: impl Fn(i32, i32) -> [f32; 3]) -> [f32; 2] {
    // 칸의 오른쪽 픽셀이면 오른쪽 칸과, 왼쪽 픽셀이면 왼쪽 칸과 섞는다.
    let side = |odd: usize| odd as i32 * 2 - 1;
    let (dx, dy) = (side(odd.0), side(odd.1));
    let (mut mean, mut both) = ([0.0; 3], [0.0; 3]);
    let (mut low, mut high) = ([255.0f32; 2], [0.0f32; 2]);
    for (share, s) in [
        (0.5625, cell(0, 0)),
        (0.1875, cell(dx, 0)),
        (0.1875, cell(0, dy)),
        (0.0625, cell(dx, dy)),
    ] {
        for i in 0..3 {
            mean[i] += share * s[i];
            both[i] += share * s[i] * s[2];
        }
        for i in 0..2 {
            low[i] = low[i].min(s[i]);
            high[i] = high[i].max(s[i]);
        }
    }
    let spread = |i: usize| both[i] - mean[i] * mean[2];
    [0, 1].map(|i| {
        let moved = mean[i] + spread(i) / (spread(2) + NOISE) * (light - mean[2]);
        let over = SLACK * (high[i] - low[i]);
        moved.clamp((low[i] - over).max(0.0), (high[i] + over).min(255.0))
    })
}

/// 견줄 그림: 왼쪽은 어두운 바탕, 오른쪽은 흰 바탕에 여러 색의 글자 같은 획.
///
/// [`jojal_core::video::color_chart`]에는 밝기와 색이 함께 바뀌는 자리가 드물어서 되살리는 식이 드러나지 않는다.
pub fn letters(w: u32, h: u32) -> I420Buffer {
    frame(w, h, |x, y| {
        let ground = if x < w / 2 { 30.0 } else { 255.0 };
        // 획마다 색이 조금씩 다르다.
        let turn = (x / 11) as f32 * 0.9 + (y / 17) as f32 * 0.4;
        let ink = [0.0, 2.1, 4.2].map(|third| 127.5 + 120.0 * (turn + third).sin());
        let s = stroke(x, y);
        yuv(ink.map(|ink| ground + (ink - ground) * s))
    })
}

type Yuv = [f32; 3];

fn yuv([r, g, b]: [f32; 3]) -> Yuv {
    [
        16.0 + 0.256788 * r + 0.504129 * g + 0.097906 * b,
        128.0 - 0.148223 * r - 0.290993 * g + 0.439216 * b,
        128.0 + 0.439216 * r - 0.367788 * g - 0.071427 * b,
    ]
}

/// 픽셀마다 정한 색을 영상처럼 줄여 담는다.
fn frame(w: u32, h: u32, at: impl Fn(u32, u32) -> Yuv) -> I420Buffer {
    let mut f = I420Buffer::new_black(w, h);
    let (sy, su, sv) = f.strides();
    let (y, u, v) = f.data_mut();
    for (row, x) in (0..h).flat_map(|r| (0..w).map(move |x| (r, x))) {
        y[(row * sy + x) as usize] = at(x, row)[0].round() as u8;
    }
    for (row, x) in (0..h.div_ceil(2)).flat_map(|r| (0..w.div_ceil(2)).map(move |x| (r, x))) {
        let mean = |i: usize| {
            let four = [(0, 0), (1, 0), (0, 1), (1, 1)];
            let at =
                |(dx, dy): (u32, u32)| at((2 * x + dx).min(w - 1), (2 * row + dy).min(h - 1))[i];
            (four.map(at).iter().sum::<f32>() / 4.0).round() as u8
        };
        u[(row * su + x) as usize] = mean(1);
        v[(row * sv + x) as usize] = mean(2);
    }
    f
}

/// 글자 같은 획: 한두 픽셀 굵기의 세로, 가로, 비스듬한 선. 0이면 바탕, 1이면 글자다.
fn stroke(x: u32, y: u32) -> f32 {
    let (gx, gy) = (x % 11, y % 17);
    let slant = (gx as f32 - 2.0 - gy as f32 * 0.4).abs();
    let upright: f32 = match gx {
        8 => 1.0,
        9 => 0.4,
        _ => 0.0,
    };
    let level: f32 = if gy == 3 || gy == 12 { 0.8 } else { 0.0 };
    if gy > 14 {
        return 0.0;
    }
    upright.max(level).max((1.3 - slant).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::super::scale::expected;
    use super::*;
    use jojal_core::video::{color_chart, rgba_len, write_rgba};

    /// 예전 방법: 색 판을 이어서 늘리기만 한다.
    fn plain(f: &I420Buffer) -> Vec<[f32; 2]> {
        let (w, h) = (f.width() as usize, f.height() as usize);
        let ((_, u, v), (_, su, sv)) = (f.data(), f.strides());
        let near = |at: usize, end: usize| {
            let p = (at as f32 + 0.5) / 2.0 - 0.5;
            let cell = |i: f32| i.clamp(0.0, (end - 1) as f32) as usize;
            (cell(p.floor()), cell(p.floor() + 1.0), p - p.floor())
        };
        let mix = |plane: &[u8], stride: u32, x: usize, row: usize| {
            let (x0, x1, fx) = near(x, w.div_ceil(2));
            let (y0, y1, fy) = near(row, h.div_ceil(2));
            let at = |x: usize, y: usize| f32::from(plane[y * stride as usize + x]);
            let line = |y| at(x0, y) * (1.0 - fx) + at(x1, y) * fx;
            line(y0) * (1.0 - fy) + line(y1) * fy
        };
        (0..h)
            .flat_map(|row| (0..w).map(move |x| (x, row)))
            .map(|(x, row)| [mix(u, su, x, row), mix(v, sv, x, row)])
            .collect()
    }

    /// 1: 색 있는 글자의 색이 원본에 훨씬 가깝다.
    #[test]
    fn colored_letters_bleed_much_less() {
        let (dark, white) = ([30.0; 3], [255.0; 3]);
        for (ground, ink) in [
            (dark, [255.0, 90.0, 90.0]),
            (dark, [90.0, 200.0, 255.0]),
            (dark, [255.0, 210.0, 90.0]),
            (dark, [130.0, 230.0, 130.0]),
            (white, [20.0, 60.0, 200.0]),
            (white, [200.0, 30.0, 30.0]),
            (white, [0.0, 120.0, 60.0]),
        ] {
            let at = |x, y| {
                let s = stroke(x, y);
                yuv([0, 1, 2].map(|i| ground[i] + (ink[i] - ground[i]) * s))
            };
            let f = frame(110, 85, at);
            let error = |got: Vec<[f32; 2]>| {
                let all = (0..85).flat_map(|y| (0..110).map(move |x| (x, y)));
                all.zip(got)
                    .map(|((x, y), [u, v])| {
                        let want = at(x, y);
                        (u - want[1]).powi(2) + (v - want[2]).powi(2)
                    })
                    .sum::<f32>()
            };
            let (new, old) = (error(restored(&f)), error(plain(&f)));
            assert!(new < old / 4.0, "{ground:?} {ink:?}: {new} / {old}");
        }
    }

    /// 2: 밝기가 그대로면 예전처럼 부드럽게 잇는다.
    #[test]
    fn colors_without_light_are_joined_as_before() {
        let f = frame(66, 39, |x, y| {
            let (u, v) = ((x * 7 + y * 3) % 200, (x + y * 11) % 180);
            [120.0, 30.0 + u as f32, 40.0 + v as f32]
        });
        for (new, old) in restored(&f).iter().zip(plain(&f)) {
            for (a, b) in new.iter().zip(old) {
                assert!((a - b).abs() < 0.01, "{new:?} {old:?}");
            }
        }
    }

    /// 3: 회색 글자는 회색이다.
    #[test]
    fn gray_letters_stay_gray() {
        let f = frame(110, 85, |x, y| [235.0 - 200.0 * stroke(x, y), 128.0, 128.0]);
        for [r, g, b] in colors(&f) {
            assert!(r == g && g == b, "{r} {g} {b}");
        }
    }

    /// 4: 튀는 밝기 하나가 둘레에 없는 색을 만들지 않는다.
    #[test]
    fn a_lone_bright_pixel_makes_no_new_color() {
        // 색은 칸마다 2씩, 밝기는 10씩 함께 바뀌는 자리에 아주 밝은 픽셀 하나
        let at = |x: u32, _| {
            let c = ((x / 2) % 2) as f32;
            [60.0 + 10.0 * c, 120.0 + 2.0 * c, 140.0 - 2.0 * c]
        };
        let mut f = frame(32, 32, at);
        let stride = f.strides().0 as usize;
        f.data_mut().0[16 * stride + 17] = 235;
        for [u, v] in restored(&f) {
            assert!((118.0..=124.0).contains(&u), "{u}");
            assert!((136.0..=142.0).contains(&v), "{v}");
        }
    }

    /// 3: 넓은 자리의 색은 CPU로 바꾼 것과 같고, 색이 바뀌는 자리는 계단지지 않는다.
    #[test]
    fn colors_match_and_change_smoothly() {
        let chart = color_chart(640, 352, 0);
        let mut rgba = vec![0; rgba_len(640, 352)];
        write_rgba(&chart, &mut rgba);
        let got = expected(&chart, (640, 352));
        // 색 그림은 색 칸이 20x11칸씩 같은 색이다. 색이 바뀌는 자리의 둘레는 뺀다.
        let inside = |at: usize, end: usize| (at - 2) * 16 / end == (at + 2) * 16 / end;
        let mut flat = 0;
        for (y, x) in (2..350).flat_map(|y| (2..638).map(move |x| (y, x))) {
            if inside(x, 640) && inside(y, 352) {
                flat += 1;
                let g = got.as_slice()[y * 640 + x];
                let want = rgba.as_chunks::<4>().0[y * 640 + x];
                for (a, b) in [g.r, g.g, g.b].into_iter().zip(want) {
                    assert!(a.abs_diff(b) <= 2, "({x}, {y}) {g:?} {want:?}");
                }
            }
        }
        assert!(flat > 100_000, "넓은 자리가 {flat}픽셀뿐");

        // 왼쪽은 파랑 쪽, 오른쪽은 노랑 쪽: 가운데 두 픽셀이 그 사이 색이다.
        let mut f = frame(8, 2, |_, _| [120.0, 128.0, 128.0]);
        f.data_mut().1[..4].copy_from_slice(&[100, 100, 156, 156]);
        let blue = |x: usize| expected(&f, (8, 2)).as_slice()[x].b;
        let steps: Vec<u8> = (2..6).map(blue).collect();
        assert!(steps.is_sorted() && steps[0] < steps[1] && steps[1] < steps[2]);
    }
}
