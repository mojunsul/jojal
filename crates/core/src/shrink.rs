//! 찍은 화면을 보낼 크기로 줄이는 방법 (이슈 #228).
//!
//! libwebrtc의 줄이기(libyuv)는 빠르지만 원본 픽셀을 고르게 쓰지 않는다. Retina 화면을 절반 아래로
//! 줄이면 글자의 획이 뭉개져서, 1080p로 보내도 720p처럼 보였다. 여기서는 줄어드는 만큼 넓은 자리를
//! 삼차식([`weight`])으로 섞는다. 받는 쪽이 창에 맞출 때(앱의 `gpu_video/scale.rs`)와 같은 식이다.
//!
//! 1초에 60장을 바꾸므로 정수로 계산하고, 안쪽 반복을 컴파일러가 한 번에 여러 픽셀씩 묶을 수 있게 썼다.

use crate::video::{I420Buffer, VideoBuffer};

/// 삼차식의 또렷함. 글자 그림에서 Lanczos와 가장 비슷한 값.
const SHARPNESS: f32 = 0.75;

/// 섞는 비율을 정수로 나타낼 때의 1.
const ONE: i32 = 1 << 14;

/// 마지막에 반올림하려고 더하는 값. 가로로 섞으면 픽셀 하나가 `16 × ONE`이 된다.
const HALF: i32 = ONE * 16 / 2;

/// 가로로 섞는 픽셀 수는 이만큼씩 묶는다.
const LANE: usize = 8;

/// 가운데에서 `x`만큼 떨어진 픽셀을 섞는 비율. 두 픽셀 밖은 0이다.
fn weight(x: f32) -> f32 {
    let (x, c) = (x.abs(), SHARPNESS);
    if x < 1.0 {
        ((2.0 - c) * x + (c - 3.0)) * x * x + 1.0
    } else if x < 2.0 {
        ((-c * x + 5.0 * c) * x - 8.0 * c) * x + 4.0 * c
    } else {
        0.0
    }
}

/// 줄인 뒤의 칸마다 섞을 원본 칸들.
struct Mixes {
    /// 칸마다 섞기 시작하는 자리
    firsts: Vec<usize>,
    /// 한 칸에 섞는 원본 칸 수
    count: usize,
    /// 칸마다 `count`개씩. 더하면 정확히 [`ONE`]이다. 그래야 한 가지 색이 그대로 남는다.
    shares: Vec<i16>,
}

impl Mixes {
    /// `from`칸을 `to`칸으로 줄인다. 섞는 칸 수는 `round`의 배수로 맞춘다 (원본이 더 짧으면 다 쓴다).
    fn new(from: usize, to: usize, round: usize) -> Self {
        let ratio = from as f32 / to as f32;
        let wide = ratio.max(1.0);
        let count = ((4.0 * wide).ceil() as usize)
            .next_multiple_of(round)
            .min(from);
        let (mut firsts, mut shares) = (Vec::with_capacity(to), Vec::with_capacity(to * count));
        for at in 0..to {
            let center = (at as f32 + 0.5) * ratio - 0.5;
            let start = (center - 2.0 * wide).floor() as isize + 1;
            let first = start.clamp(0, (from - count) as isize) as usize;
            let mut cells = vec![0.0_f32; count];
            // 가장자리 밖은 끝 칸을 이어 쓴다.
            for i in start..(center + 2.0 * wide).ceil() as isize {
                let cell = i.clamp(0, from as isize - 1) as usize - first;
                cells[cell] += weight((i as f32 - center) / wide);
            }
            let total: f32 = cells.iter().sum();
            let here = shares.len();
            shares.extend(
                cells
                    .iter()
                    .map(|s| (s / total * ONE as f32).round() as i16),
            );
            let here = &mut shares[here..];
            let off = ONE - here.iter().map(|s| i32::from(*s)).sum::<i32>();
            let largest = (0..count).max_by_key(|i| here[*i]).unwrap_or(0);
            here[largest] += off as i16;
            firsts.push(first);
        }
        Self {
            firsts,
            count,
            shares,
        }
    }

    /// GPU에 줄 모양으로.
    #[cfg(target_os = "macos")]
    fn for_gpu(&self) -> jojal_screen::Mix {
        jojal_screen::Mix {
            firsts: self.firsts.iter().map(|first| *first as u32).collect(),
            count: self.count as u32,
            shares: (self.shares.iter())
                .map(|share| f32::from(*share) / ONE as f32)
                .collect(),
        }
    }

    /// 칸마다 시작하는 자리와 섞는 비율.
    fn iter(&self) -> impl Iterator<Item = (usize, &[i16])> {
        let firsts = self.firsts.iter().copied();
        firsts.zip(self.shares.chunks_exact(self.count))
    }
}

/// 한 판(밝기나 색 하나)의 픽셀과 줄 간격, 크기.
struct Plane<'a> {
    data: &'a [u8],
    stride: usize,
    size: (usize, usize),
}

/// 줄에 `share`를 곱해 `sums`에 더한다. 곱의 위쪽 16비트만 남겨야 여러 칸을 묶을 수 있어서,
/// 값은 픽셀 하나를 16으로 나눈 자리까지만 남는다.
///
/// `share`는 같은 값 여러 개다. 값 하나로 받으면 컴파일러가 32비트 곱셈을 써서 몇 배 느리다.
fn add_line(sums: &mut [i16], line: &[i16], share: &[i16; LANE]) {
    let part = |v: i16, share: i16| ((i32::from(v) * i32::from(share)) >> 16) as i16;
    let (mut sums, mut line) = (sums.chunks_exact_mut(LANE), line.chunks_exact(LANE));
    for (sums, line) in sums.by_ref().zip(line.by_ref()) {
        for i in 0..LANE {
            sums[i] += part(line[i], share[i]);
        }
    }
    for (sum, v) in sums.into_remainder().iter_mut().zip(line.remainder()) {
        *sum += part(*v, share[0]);
    }
}

/// 세로로 섞은 줄을 가로로 섞는다. 섞는 칸 수(`N`)가 정해져 있으면 컴파일러가 묶어서 계산한다.
fn blend<const N: usize>(row: &[i16], across: &Mixes, out: &mut [u8]) {
    for (v, (first, shares)) in out.iter_mut().zip(across.iter()) {
        let (cells, shares) = (&row[first..first + N], &shares[..N]);
        let mut sum = HALF;
        for i in 0..N {
            sum += i32::from(cells[i]) * i32::from(shares[i]);
        }
        *v = (sum >> 18).clamp(0, 255) as u8;
    }
}

/// [`blend`]와 같지만 섞는 칸 수를 가리지 않는다.
fn blend_any(row: &[i16], across: &Mixes, out: &mut [u8]) {
    for (v, (first, shares)) in out.iter_mut().zip(across.iter()) {
        let cells = row[first..].iter().zip(shares);
        let sum: i32 = cells.map(|(v, s)| i32::from(*v) * i32::from(*s)).sum();
        *v = ((sum + HALF) >> 18).clamp(0, 255) as u8;
    }
}

/// `from`을 `to` 크기로 줄인 것 가운데 `skip`번째 줄부터를 `out`에 채운다.
fn shrink_plane(from: &Plane, out: &mut [u8], out_stride: usize, to: (usize, usize), skip: usize) {
    let (w, h) = from.size;
    let across = Mixes::new(w, to.0, LANE / 2);
    let down = Mixes::new(h, to.1, 1);
    let down_shares: Vec<[i16; LANE]> = down.shares.iter().map(|s| [*s; LANE]).collect();
    let down_shares = down_shares.chunks_exact(down.count);
    // 64를 곱한 원본 줄. 세로로 섞는 데 쓸 만큼만 돌려 쓴다.
    let mut lines = vec![vec![0_i16; w]; down.count];
    let (mut ready, mut row) = (0, vec![0_i16; w]);
    let outs = out.chunks_mut(out_stride);
    for ((&first, shares), out) in down.firsts.iter().zip(down_shares).skip(skip).zip(outs) {
        for y in ready.max(first)..first + down.count {
            let line = &mut lines[y % down.count];
            for (v, from) in line.iter_mut().zip(&from.data[y * from.stride..]) {
                *v = i16::from(*from) << 6;
            }
        }
        ready = first + down.count;
        // `add_line`이 줄마다 버리는 끝자리를 미리 더해 둔다.
        row.fill((down.count / 2) as i16);
        for (y, share) in (first..).zip(shares).filter(|(_, s)| s[0] != 0) {
            add_line(&mut row, &lines[y % down.count], share);
        }
        let out = &mut out[..to.0];
        match across.count {
            4 => blend::<4>(&row, &across, out),
            8 => blend::<8>(&row, &across, out),
            12 => blend::<12>(&row, &across, out),
            _ => blend_any(&row, &across, out),
        }
    }
}

/// GPU로 `from` 크기를 `to` 크기로 줄일 때 세로와 가로를 섞는 비율. [`shrink`]와 같다.
#[cfg(target_os = "macos")]
pub(crate) fn mixes_for_gpu(from: (u32, u32), to: (u32, u32)) -> [jojal_screen::Mix; 2] {
    [(from.1, to.1), (from.0, to.0)]
        .map(|(from, to)| Mixes::new(from as usize, to as usize, 1).for_gpu())
}

/// 비율과 상관없이 `to` 크기로 줄인 그림을 만든다.
pub(crate) fn shrink(from: &I420Buffer, to: (u32, u32)) -> I420Buffer {
    let mut out = I420Buffer::new(to.0, to.1);
    let (y, u, v) = from.data();
    let (sy, su, sv) = from.strides();
    let (oy, ou, ov) = out.strides();
    let (dy, du, dv) = out.data_mut();
    let whole = |(w, h): (u32, u32)| (w as usize, h as usize);
    let halved = |(w, h): (u32, u32)| (w.div_ceil(2) as usize, h.div_ceil(2) as usize);
    let size = (from.width(), from.height());
    let all = (whole(size), whole(to));
    let colors = (halved(size), halved(to));
    let shrink_plane = |data, stride: u32, (size, to), out, out_stride: u32, skip| {
        let plane = Plane {
            data,
            stride: stride as usize,
            size,
        };
        shrink_plane(&plane, out, out_stride as usize, to, skip);
    };
    // 1초에 60장이라 셋으로 나눠 함께 한다: 밝기의 위쪽 절반, 아래쪽 절반, 색 둘.
    let half = to.1 as usize / 2;
    let (top, bottom) = dy.split_at_mut(half * oy as usize);
    std::thread::scope(|s| {
        s.spawn(|| shrink_plane(y, sy, all, top, oy, 0));
        s.spawn(|| {
            shrink_plane(u, su, colors, du, ou, 0);
            shrink_plane(v, sv, colors, dv, ov, 0);
        });
        shrink_plane(y, sy, all, bottom, oy, half);
    });
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::capture::bgra_to_i420_fit;
    use std::f64::consts::PI;

    /// `at(x, y)`가 주는 색(파랑, 초록, 빨강)으로 채운 화면을 `max` 안으로 줄인다.
    fn fit(size: (u32, u32), max: (u32, u32), at: impl Fn(u32, u32) -> [u8; 3]) -> I420Buffer {
        let (w, h) = size;
        let data: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let [b, g, r] = at(x, y);
                [b, g, r, 255]
            })
            .collect();
        bgra_to_i420_fit(&data, w * 4, w, h, max).unwrap()
    }

    /// 밝기 판을 줄 간격 없이.
    pub(crate) fn luma(f: &I420Buffer) -> Vec<f64> {
        let (w, stride) = (f.width() as usize, f.strides().0 as usize);
        let rows = f.data().0.chunks(stride).take(f.height() as usize);
        rows.flat_map(|r| r[..w].iter().map(|v| f64::from(*v)))
            .collect()
    }

    /// 어두운 바탕에 굵기 3픽셀쯤인 획이 여러 방향으로 놓인 화면 (Retina의 작은 글자 같은 것).
    pub(crate) fn letters(x: u32, y: u32) -> [u8; 3] {
        let (cell_x, cell_y) = (x / 15, y / 34);
        let (dx, dy) = ((x % 15) as i32, (y % 34) as i32);
        let kind = (cell_x * 7 + cell_y * 13) % 6;
        let inside = (4..28).contains(&dy) && dx < 12;
        let stroke = match kind {
            0 => dx < 3 || (14..17).contains(&dy),
            1 => (dy - 4 - dx * 2).abs() < 4,
            2 => !(7..25).contains(&dy) || dx >= 9,
            3 => (dx - 6).pow(2) + (dy - 16).pow(2) <= 36 && (dx - 6).pow(2) + (dy - 16).pow(2) > 9,
            4 => (4..7).contains(&dx) || dy >= 25,
            _ => false,
        };
        if inside && stroke {
            [212, 212, 212]
        } else {
            [30, 30, 30]
        }
    }

    /// 소수로 천천히 계산한 기준 (Lanczos, 여섯 픽셀).
    pub(crate) fn lanczos(
        from: &[f64],
        (w, h): (usize, usize),
        (tw, th): (usize, usize),
    ) -> Vec<f64> {
        let sinc = |x: f64| {
            if x == 0.0 {
                1.0
            } else {
                (PI * x).sin() / (PI * x)
            }
        };
        let line = |n: usize, to: usize, read: &dyn Fn(usize) -> f64| -> Vec<f64> {
            let ratio = n as f64 / to as f64;
            (0..to)
                .map(|at| {
                    let center = (at as f64 + 0.5) * ratio - 0.5;
                    let reach = 3.0 * ratio;
                    let (mut sum, mut total) = (0.0, 0.0);
                    for i in (center - reach).ceil() as isize..=(center + reach).floor() as isize {
                        let x = (i as f64 - center) / ratio;
                        let share = sinc(x) * sinc(x / 3.0);
                        sum += share * read(i.clamp(0, n as isize - 1) as usize);
                        total += share;
                    }
                    sum / total
                })
                .collect()
        };
        let rows: Vec<Vec<f64>> = (0..h).map(|y| line(w, tw, &|x| from[y * w + x])).collect();
        let columns: Vec<Vec<f64>> = (0..tw).map(|x| line(h, th, &|y| rows[y][x])).collect();
        (0..th)
            .flat_map(|y| columns.iter().map(move |c| c[y].round().clamp(0.0, 255.0)))
            .collect()
    }

    /// 얼마나 같은지 (PSNR, dB).
    pub(crate) fn likeness(a: &[f64], b: &[f64]) -> f64 {
        assert_eq!(a.len(), b.len());
        let apart: f64 = a.iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum();
        10.0 * (255.0 * 255.0 / (apart / a.len() as f64).max(1e-9)).log10()
    }

    #[test]
    fn small_letters_stay_as_sharp_as_the_reference() {
        let size = (684, 444);
        let whole = luma(&fit(size, size, letters));
        for max in [(332, 1080), (1920, 334), (650, 1080)] {
            let small = fit(size, max, letters);
            let to = (small.width() as usize, small.height() as usize);
            let want = lanczos(&whole, (size.0 as usize, size.1 as usize), to);
            let same = likeness(&luma(&small), &want);
            println!("{to:?}: {same:.1}dB");
            assert!(same > 40.0, "{to:?}로 줄인 글자가 {same:.1}dB만 같음");
        }
    }

    #[test]
    fn thin_lines_do_not_vanish_anywhere() {
        // 세 칸마다 한 줄. 어디를 봐도 평균 밝기가 비슷해야 한다.
        let size = (600, 600);
        for across in [true, false] {
            for to in [180, 200, 292, 410, 570] {
                let small = fit(size, (to, to), |x, y| {
                    [if (if across { x } else { y }) % 3 == 0 {
                        200
                    } else {
                        50
                    }; 3]
                });
                let all = luma(&small);
                let n = to as usize;
                let average = all.iter().sum::<f64>() / all.len() as f64;
                assert!((average - 102.0).abs() < 1.5, "{to}: 평균 {average:.1}");
                // 가장자리를 빼고 15칸씩
                for from in (6..n - 24).step_by(5) {
                    let seen = (from..from + 15)
                        .map(|i| all[if across { n * n / 2 + i } else { i * n + n / 2 }])
                        .sum::<f64>()
                        / 15.0;
                    assert!((seen - average).abs() < 16.0, "{to}의 {from}: {seen:.1}");
                }
            }
        }
    }

    #[test]
    fn one_color_stays_exactly_the_same() {
        for (size, max) in [
            ((3420, 30), (1660, 1080)),
            ((31, 500), (1920, 97)),
            ((9, 9), (6, 6)),
            ((300, 2), (40, 40)),
            ((100, 100), (98, 98)),
        ] {
            let whole = fit(size, size, |_, _| [200, 120, 40]);
            let small = fit(size, max, |_, _| [200, 120, 40]);
            let first = |f: &I420Buffer| (f.data().0[0], f.data().1[0], f.data().2[0]);
            let (y, u, v) = first(&whole);
            assert!(small.width() < size.0 || small.height() < size.1);
            assert!(luma(&small).iter().all(|l| *l == f64::from(y)), "{size:?}");
            assert_eq!(first(&small), (y, u, v), "{size:?}");
            let (_, last_u, last_v) = small.data();
            assert_eq!((last_u[last_u.len() - 1], last_v[last_v.len() - 1]), (u, v));
        }
    }

    #[test]
    fn small_white_dots_do_not_wrap_around_to_black() {
        // 섞다 보면 작은 흰 네모의 가운데는 255를 넘게 밝아진다.
        let white = |at: u32| at % 15 < 5;
        let small = fit((684, 684), (332, 332), |x, y| {
            [if white(x) && white(y) { 255 } else { 0 }; 3]
        });
        let n = small.width() as usize;
        for (i, v) in luma(&small).iter().enumerate() {
            let middle = |at: usize| ((at as f64 + 0.5) * 684.0 / 332.0 % 15.0 - 2.5).abs() < 0.5;
            if middle(i % n) && middle(i / n) {
                assert!(*v > 210.0, "{}, {}: {v}", i % n, i / n);
            }
        }
    }

    #[test]
    fn colors_stay_under_their_pixels() {
        // 왼쪽은 빨강, 오른쪽은 파랑. 색이 바뀌는 자리가 밝기가 바뀌는 자리와 같아야 한다.
        let small = fit((800, 400), (360, 360), |x, _| {
            if x < 400 {
                [0, 0, 255]
            } else {
                [255, 0, 0]
            }
        });
        let (w, half) = (small.width() as usize, small.width() as usize / 2);
        let row = small.strides().1 as usize * 40;
        let (_, u, v) = small.data();
        let (u, v) = (&u[row..][..half], &v[row..][..half]);
        let (edge, middle) = (half / 2, |a: u8, b: u8| (i32::from(a) + i32::from(b)) / 2);
        assert_eq!((w, half), (360, 180));
        for i in 0..half {
            let red = i32::from(v[i]) > middle(v[0], v[half - 1]);
            let blue = i32::from(u[i]) > middle(u[0], u[half - 1]);
            assert_eq!((red, blue), (i < edge, i >= edge), "{i}칸");
        }
        let all = luma(&small);
        let bright = |x: usize| all[80 * w + x] > (all[80 * w] + all[80 * w + w - 1]) / 2.0;
        assert!(bright(w / 2 - 1) && !bright(w / 2));
    }

    #[test]
    fn shares_always_add_up_to_one() {
        for (from, to) in [(3420, 1660), (2224, 1080), (5, 2), (2, 1), (7, 6), (3, 3)] {
            for round in [1, LANE] {
                let all = Mixes::new(from, to, round);
                assert_eq!(all.iter().count(), to);
                for (first, shares) in all.iter() {
                    let sum: i32 = shares.iter().map(|s| i32::from(*s)).sum();
                    assert_eq!(sum, ONE, "{from} → {to}");
                    assert!(first + shares.len() <= from);
                }
            }
        }
    }
}
