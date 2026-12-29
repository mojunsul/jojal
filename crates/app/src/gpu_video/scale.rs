//! 받은 화면을 보이는 자리의 크기로 줄이고 키우는 방법 (이슈 #219).
//!
//! 그래픽 카드의 기본 방법은 둘레 픽셀 네 개만 섞는다. 절반 아래로 줄이면 건너뛴 픽셀에 있던 글자의
//! 획이 빠지고, 키우면 테두리가 번진다. 여기서는 삼차식([`weight`])으로 섞고, 줄일 때는 줄어드는
//! 만큼 넓은 자리를 섞는다. 그리는 일은 셰이더([`super::gl`])가 하고, 같은 식을 CPU로 옮긴
//! [`expected`]로 셰이더가 맞게 그리는지 견준다.

use jojal_core::video::{I420Buffer, VideoBuffer};
use slint::{Rgb8Pixel, SharedPixelBuffer};

/// 삼차식의 또렷함. 0.5는 부드럽고, 크면 또렷해지다가 글자 둘레에 테가 생긴다.
/// 화면 그림을 1.5배로 키워 원본과 견줬을 때 0.75가 Lanczos와 거의 같았다.
pub const SHARPNESS: f32 = 0.75;

/// 비율을 지키며 `area` 안에 드는 가장 큰 크기.
pub fn fitted(size: (u32, u32), area: (u32, u32)) -> (u32, u32) {
    let (w, h) = (u64::from(size.0.max(1)), u64::from(size.1.max(1)));
    let (aw, ah) = (u64::from(area.0), u64::from(area.1));
    let share = |a: u64, b: u64, c: u64| ((a * b + c / 2) / c).max(1) as u32;
    if aw * h <= ah * w {
        (area.0.max(1), share(h, aw, w))
    } else {
        (share(w, ah, h), area.1.max(1))
    }
}

/// 가운데에서 `x`만큼 떨어진 픽셀을 섞는 비율. 두 픽셀 밖은 0이다.
pub fn weight(x: f32) -> f32 {
    let (x, c) = (x.abs(), SHARPNESS);
    if x < 1.0 {
        ((2.0 - c) * x + (c - 3.0)) * x * x + 1.0
    } else if x < 2.0 {
        ((-c * x + 5.0 * c) * x - 8.0 * c) * x + 4.0 * c
    } else {
        0.0
    }
}

/// 셰이더가 그려야 할 그림을 CPU로 만든다. 견줄 때만 쓴다.
pub fn expected(frame: &I420Buffer, area: (u32, u32)) -> SharedPixelBuffer<Rgb8Pixel> {
    let size = (frame.width(), frame.height());
    let to = fitted(size, area);
    let mut rgb = colors(frame);
    if to != size {
        rgb = resize(&rgb, size, to.0, true);
        rgb = resize(&rgb, (to.0, size.1), to.1, false);
    }
    let bytes: Vec<u8> = rgb.iter().flatten().map(|v| *v as u8).collect();
    SharedPixelBuffer::clone_from_slice(&bytes, to.0, to.1)
}

/// 색을 바꾼다. 색 판은 절반 크기라 둘레를 이어 가며 늘린다.
fn colors(frame: &I420Buffer) -> Vec<[f32; 3]> {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let (y, u, v) = frame.data();
    let (sy, su, sv) = frame.strides();
    let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
    // 픽셀 가운데가 놓이는 색 칸 둘과 섞는 비율
    let near = |at: usize, end: usize| {
        let p = (at as f32 + 0.5) / 2.0 - 0.5;
        let first = p.floor();
        let cell = |i: f32| i.clamp(0.0, (end - 1) as f32) as usize;
        (cell(first), cell(first + 1.0), p - first)
    };
    let chroma = |plane: &[u8], stride: u32, x: usize, row: usize| {
        let ((x0, x1, fx), (y0, y1, fy)) = (near(x, hw), near(row, hh));
        let at = |x: usize, y: usize| f32::from(plane[y * stride as usize + x]);
        let line = |y| at(x0, y) * (1.0 - fx) + at(x1, y) * fx;
        line(y0) * (1.0 - fy) + line(y1) * fy - 128.0
    };
    (0..h)
        .flat_map(|row| (0..w).map(move |x| (x, row)))
        .map(|(x, row)| {
            let l = 1.164383 * (f32::from(y[row * sy as usize + x]) - 16.0);
            let (u, v) = (chroma(u, su, x, row), chroma(v, sv, x, row));
            [
                l + 1.596027 * v,
                l - 0.391762 * u - 0.812968 * v,
                l + 2.0 * u,
            ]
            .map(whole)
        })
        .collect()
}

fn whole(v: f32) -> f32 {
    v.round().clamp(0.0, 255.0)
}

/// 가로나 세로 한 쪽만 `to`로 바꾼다.
fn resize(src: &[[f32; 3]], (w, h): (u32, u32), to: u32, across: bool) -> Vec<[f32; 3]> {
    let (from, lines) = if across { (w, h) } else { (h, w) };
    let ratio = from as f32 / to as f32;
    let wide = ratio.max(1.0);
    let pick = |i: u32, line: u32| {
        let (x, y) = if across { (i, line) } else { (line, i) };
        src[(y * w + x) as usize]
    };
    let one = |at: u32, line: u32| {
        let center = (at as f32 + 0.5) * ratio - 0.5;
        let first = (center - 2.0 * wide).ceil() as i32;
        let last = (center + 2.0 * wide).floor() as i32;
        let (mut sum, mut total) = ([0.0; 3], 0.0);
        for i in first..=last {
            let share = weight((i as f32 - center) / wide);
            let p = pick(i.clamp(0, from as i32 - 1) as u32, line);
            for (s, v) in sum.iter_mut().zip(p) {
                *s += share * v;
            }
            total += share;
        }
        sum.map(|s| whole(s / total))
    };
    let (out_w, out_h) = if across { (to, lines) } else { (lines, to) };
    (0..out_h)
        .flat_map(|y| (0..out_w).map(move |x| (x, y)))
        .map(|(x, y)| if across { one(x, y) } else { one(y, x) })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojal_core::video::{color_chart, rgba_len, write_rgba};

    fn gray(w: u32, h: u32, luma: impl Fn(u32, u32) -> u8) -> I420Buffer {
        let mut f = I420Buffer::new_black(w, h);
        let stride = f.strides().0;
        let y = f.data_mut().0;
        for (row, x) in (0..h).flat_map(|r| (0..w).map(move |x| (r, x))) {
            y[(row * stride + x) as usize] = luma(x, row);
        }
        f
    }

    fn red(p: &SharedPixelBuffer<Rgb8Pixel>, x: u32, y: u32) -> f32 {
        f32::from(p.as_slice()[(y * p.width() + x) as usize].r)
    }

    #[test]
    fn picture_fills_one_side_of_its_place() {
        assert_eq!(fitted((1920, 1080), (1920, 1080)), (1920, 1080));
        assert_eq!(fitted((1660, 1080), (1920, 1080)), (1660, 1080));
        assert_eq!(fitted((1920, 1080), (2940, 1912)), (2940, 1654));
        assert_eq!(fitted((1920, 1080), (900, 700)), (900, 506));
        assert_eq!(fitted((360, 1080), (900, 700)), (233, 700));
        assert_eq!(fitted((1920, 1), (100, 100)), (100, 1), "없어지지 않는다");
        assert_eq!(fitted((1920, 1080), (0, 0)), (1, 1));
    }

    #[test]
    fn weights_meet_where_the_pieces_join() {
        assert_eq!((weight(0.0), weight(1.0), weight(2.0)), (1.0, 0.0, 0.0));
        assert_eq!((weight(2.5), weight(-0.5)), (0.0, weight(0.5)));
        assert!(weight(0.999).abs() < 0.01 && weight(1.001).abs() < 0.01);
        for at in [0.0, 0.2, 0.5, 0.9] {
            let sum: f32 = (-2..=2).map(|i| weight(i as f32 - at)).sum();
            assert!((sum - 1.0).abs() < 1e-5, "{at}: {sum}");
        }
    }

    /// 1: 줄여도 가는 선이 빠지지 않는다.
    #[test]
    fn thin_lines_survive_shrinking() {
        // 세 칸마다 한 픽셀짜리 흰 선. 평균 밝기는 85.
        let columns = gray(1200, 60, |x, _| if x % 3 == 0 { 235 } else { 16 });
        let rows = gray(60, 1200, |_, y| if y % 3 == 0 { 235 } else { 16 });
        for percent in [30, 40, 47, 55, 70, 90] {
            let n = 1200 * percent / 100;
            let a = expected(&columns, (n, 1000));
            let b = expected(&rows, (1000, n));
            assert_eq!((a.width(), b.height()), (n, n));
            // 선 둘쯤이 드는 자리마다 밝기를 본다.
            let span = (6 * n).div_ceil(1200).max(3);
            for start in (span..n - 2 * span).step_by(7) {
                let mean = |f: &dyn Fn(u32) -> f32| {
                    (start..start + span).map(f).sum::<f32>() / span as f32
                };
                for m in [
                    mean(&|i| red(&a, i, a.height() / 2)),
                    mean(&|i| red(&b, b.width() / 2, i)),
                ] {
                    assert!((m - 85.0).abs() < 45.0, "{percent}%의 {start}: {m}");
                }
            }
        }
    }

    /// 지금까지 쓰던 방법: 가까운 네 픽셀만 섞는다.
    fn plain(frame: &I420Buffer, to: (u32, u32)) -> Vec<f32> {
        let full = expected(frame, (frame.width(), frame.height()));
        let (w, h) = (full.width(), full.height());
        let near = |at: u32, from: u32, to: u32| {
            let p =
                ((at as f32 + 0.5) * from as f32 / to as f32 - 0.5).clamp(0.0, from as f32 - 1.0);
            (p as u32, (p as u32 + 1).min(from - 1), p.fract())
        };
        (0..to.1)
            .flat_map(|y| (0..to.0).map(move |x| (x, y)))
            .map(|(x, y)| {
                let ((x0, x1, fx), (y0, y1, fy)) = (near(x, w, to.0), near(y, h, to.1));
                let line = |y| red(&full, x0, y) * (1.0 - fx) + red(&full, x1, y) * fx;
                line(y0) * (1.0 - fy) + line(y1) * fy
            })
            .collect()
    }

    /// 2: 큰 원본을 줄여 보낸 것을 다시 키우면 예전 방법보다 원본에 가깝다.
    #[test]
    fn enlarging_is_closer_to_the_original_than_before() {
        // 여러 빠르기의 물결은 글자의 획처럼 촘촘한 곳과 성긴 곳을 함께 담는다.
        let wave = |scale: f32| {
            move |x: u32, y: u32| {
                let (x, y) = ((x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale);
                let v = (x * 1.9).sin() + (y * 1.7).sin() + ((x + y) * 0.6).sin();
                (126.0 + 33.0 * v) as u8
            }
        };
        let small = gray(200, 120, wave(1.0));
        let original = expected(&gray(306, 184, wave(1.53)), (306, 184));
        let new = expected(&small, (306, 184));
        assert_eq!((new.width(), new.height()), (306, 184));
        let old = plain(&small, (306, 184));
        let error = |at: &dyn Fn(u32, u32) -> f32| {
            let all = (8..176).flat_map(|y| (8..298).map(move |x| (x, y)));
            all.map(|(x, y)| (at(x, y) - red(&original, x, y)).powi(2))
                .sum::<f32>()
        };
        let (new, old) = (
            error(&|x, y| red(&new, x, y)),
            error(&|x, y| old[(y * 306 + x) as usize]),
        );
        assert!(new < old * 0.5, "새 방법 {new}, 예전 {old}");
    }

    /// 3: 크기가 같으면 밝기가 그대로다.
    #[test]
    fn same_size_mixes_nothing() {
        let f = gray(66, 38, |x, y| (16 + (x * 31 + y * 57) % 220) as u8);
        let mut rgba = vec![0; rgba_len(66, 38)];
        write_rgba(&f, &mut rgba);
        for area in [(66, 38), (80, 38), (66, 99)] {
            let got = expected(&f, area);
            assert_eq!((got.width(), got.height()), (66, 38), "{area:?}");
            for (a, b) in got.as_slice().iter().zip(rgba.as_chunks::<4>().0) {
                assert!(a.r.abs_diff(b[0]) <= 1, "{a:?} {b:?}");
            }
        }
    }

    /// 4: 넓은 자리의 색은 CPU로 바꾼 것과 같고, 색이 바뀌는 자리는 계단지지 않는다.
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
        let mut f = gray(8, 2, |_, _| 120);
        f.data_mut().1[..4].copy_from_slice(&[100, 100, 156, 156]);
        let blue = |x: usize| expected(&f, (8, 2)).as_slice()[x].b;
        let steps: Vec<u8> = (2..6).map(blue).collect();
        assert!(steps.is_sorted() && steps[0] < steps[1] && steps[1] < steps[2]);
    }
}
