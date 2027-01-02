//! 찍은 화면을 보낼 크기의 I420으로 바꾸기 (이슈 #234).
//!
//! 1초에 60장을 바꾸는 일이라 CPU를 아끼는 두 가지를 여기서 한다.
//! - Mac에서는 GPU로 줄인다. 쓸 수 없으면 CPU로 줄인다([`crate::shrink`]). 그림은 같다.
//! - 캡처기가 바뀐 곳이 없다고 알려 주면 바로 앞의 그림을 다시 넘긴다.

use libwebrtc::desktop_capturer::DesktopFrame;
use libwebrtc::video_frame::{I420Buffer, VideoBuffer};

use crate::capture::bgra_to_i420_fit;

/// 찍은 화면 한 장 (BGRA).
struct Shot<'a> {
    data: &'a [u8],
    /// 한 줄의 바이트 수
    stride: u32,
    size: (u32, u32),
    /// 캡처기가 앞 장에서 바뀐 곳이 있다고 적었는지
    marked: bool,
}

/// 찍은 화면을 `max` 안에 들어가는 I420으로 바꾼다.
pub(crate) struct Fitter {
    max: (u32, u32),
    /// 바로 앞에 찍은 화면의 크기와 바꾼 그림
    last: Option<((u32, u32), I420Buffer)>,
    /// 바뀐 곳을 적어 주는 캡처기인지. 한 번도 적지 않았으면 늘 바뀌었다고 본다.
    marks: bool,
    #[cfg(target_os = "macos")]
    gpu: Option<jojal_screen::GpuShrink>,
}

impl Fitter {
    pub(crate) fn new(max: (u32, u32)) -> Self {
        Self {
            max,
            last: None,
            marks: false,
            #[cfg(target_os = "macos")]
            gpu: jojal_screen::GpuShrink::new()
                .inspect_err(|e| log::warn!("화면을 CPU로 줄임: {e}"))
                .ok().filter(|_| std::env::var_os("JOJAL_CPU").is_none()),
        }
    }

    /// 너무 작거나 잘못된 화면이면 `None`.
    pub(crate) fn fit_frame(&mut self, frame: &DesktopFrame) -> Option<I420Buffer> {
        let (w, h) = (frame.width(), frame.height());
        if w < 2 || h < 2 {
            return None;
        }
        self.fit(&Shot {
            data: frame.data(),
            stride: frame.stride(),
            size: (w as u32, h as u32),
            // 다른 운영체제의 캡처기가 바뀐 곳을 빠짐없이 적는지는 확인하지 않았다.
            marked: cfg!(target_os = "macos") && std::env::var_os("JOJAL_CPU").is_none() && frame.changed(),
        })
    }

    fn fit(&mut self, shot: &Shot) -> Option<I420Buffer> {
        self.marks |= shot.marked;
        if self.marks && !shot.marked {
            if let Some((size, picture)) = &self.last {
                if *size == shot.size {
                    return Some(copy(picture));
                }
            }
        }
        let picture = self.convert(shot)?;
        if self.marks {
            self.last = Some((shot.size, copy(&picture)));
        }
        Some(picture)
    }

    fn convert(&mut self, shot: &Shot) -> Option<I420Buffer> {
        #[cfg(target_os = "macos")]
        if let Some(picture) = self.convert_with_gpu(shot) {
            return Some(picture);
        }
        let (w, h) = shot.size;
        bgra_to_i420_fit(shot.data, shot.stride, w, h, self.max)
    }

    /// 줄일 필요가 없거나 GPU가 실패하면 `None`.
    #[cfg(target_os = "macos")]
    fn convert_with_gpu(&mut self, shot: &Shot) -> Option<I420Buffer> {
        let size = (shot.size.0 & !1, shot.size.1 & !1);
        let to = crate::capture::fit_within(size.0, size.1, self.max);
        if to == size {
            return None;
        }
        let mixes = || crate::shrink::mixes_for_gpu(size, to);
        let small = (self.gpu.as_mut()?).shrink(shot.data, shot.stride, size, to, mixes)?;
        bgra_to_i420_fit(small, to.0 * 4, to.0, to.1, to)
    }
}

/// 같은 그림 하나 더.
fn copy(from: &I420Buffer) -> I420Buffer {
    let mut to = I420Buffer::new(from.width(), from.height());
    let (y, u, v) = from.data();
    let (to_y, to_u, to_v) = to.data_mut();
    to_y.copy_from_slice(y);
    to_u.copy_from_slice(u);
    to_v.copy_from_slice(v);
    to
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shrink::tests::{lanczos, letters, likeness, luma};

    /// `at(x, y)`가 주는 색으로 채운 화면. 줄마다 끝에 빈 곳이 있다.
    fn screen((w, h): (u32, u32), at: impl Fn(u32, u32) -> [u8; 3]) -> (Vec<u8>, u32) {
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                data.extend(at(x, y));
                data.push(255);
            }
            data.extend([7; 64]);
        }
        (data, w * 4 + 64)
    }

    fn shot((data, stride): &(Vec<u8>, u32), size: (u32, u32), marked: bool) -> Shot<'_> {
        Shot {
            data,
            stride: *stride,
            size,
            marked,
        }
    }

    fn gray(v: u8) -> impl Fn(u32, u32) -> [u8; 3] {
        move |_, _| [v; 3]
    }

    /// 밝기와 색 둘의 평균.
    fn levels(f: &I420Buffer) -> [f64; 3] {
        let (y, u, v) = f.data();
        [y, u, v].map(|p| p.iter().map(|v| f64::from(*v)).sum::<f64>() / p.len() as f64)
    }

    #[test]
    fn an_unchanged_screen_gives_the_last_picture_again() {
        for size in [(64, 48), (200, 150)] {
            let mut fitter = Fitter::new((100, 100));
            let (dark, light) = (screen(size, gray(40)), screen(size, gray(220)));
            let first = fitter.fit(&shot(&dark, size, true)).unwrap();
            // 바뀌지 않았다고 하면 화면을 아예 읽지 않는다
            let again = fitter.fit(&shot(&light, size, false)).unwrap();
            assert_eq!(first.data(), again.data());
            let next = fitter.fit(&shot(&light, size, true)).unwrap();
            assert!(levels(&next)[0] > levels(&first)[0] + 100.0);
            let again = fitter.fit(&shot(&dark, size, false)).unwrap();
            assert_eq!(next.data(), again.data());
        }
    }

    #[test]
    fn a_new_size_is_always_a_new_picture() {
        let mut fitter = Fitter::new((100, 100));
        let (dark, light) = (screen((60, 40), gray(40)), screen((40, 60), gray(220)));
        fitter.fit(&shot(&dark, (60, 40), true)).unwrap();
        let next = fitter.fit(&shot(&light, (40, 60), false)).unwrap();
        assert_eq!((next.width(), next.height()), (40, 60));
        assert!(levels(&next)[0] > 150.0);
    }

    #[test]
    fn a_capturer_that_never_marks_changes_still_moves() {
        let mut fitter = Fitter::new((100, 100));
        for v in [40, 220, 90] {
            let now = screen((60, 40), gray(v));
            let seen = levels(&fitter.fit(&shot(&now, (60, 40), false)).unwrap())[0];
            assert!((seen - (16.0 + f64::from(v) * 219.0 / 255.0)).abs() < 1.5);
        }
    }

    #[test]
    fn letters_stay_sharp_while_the_window_changes_size() {
        let mut fitter = Fitter::new((332, 400));
        for size in [(684, 444), (500, 300), (684, 444), (445, 685), (685, 445)] {
            let now = screen(size, letters);
            let whole = Fitter::new(size).fit(&shot(&now, size, true)).unwrap();
            let small = fitter.fit(&shot(&now, size, true)).unwrap();
            let plain = |f: &I420Buffer| (f.width() as usize, f.height() as usize);
            let want = lanczos(&luma(&whole), plain(&whole), plain(&small));
            let same = likeness(&luma(&small), &want);
            println!("{size:?} → {:?}: {same:.1}dB", plain(&small));
            assert!(same > 40.0, "{size:?}: {same:.1}dB만 같음");
        }
    }

    /// GPU로 줄인 그림이 CPU로 줄인 그림과 같다. 색까지 본다.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_gpu_gives_the_same_picture_as_the_cpu() {
        let size = (684, 444);
        let colors = |x: u32, y: u32| {
            let [v, ..] = letters(x, y);
            [v, (x / 3 % 256) as u8, (y / 2 % 256) as u8]
        };
        for max in [(332, 1080), (514, 334), (650, 1080)] {
            for at in [&letters as &dyn Fn(u32, u32) -> [u8; 3], &colors] {
                let now = screen(size, at);
                let now = shot(&now, size, true);
                let mut fitter = Fitter::new(max);
                let gpu = fitter.convert_with_gpu(&now).expect("GPU로 줄이지 못함");
                let cpu = bgra_to_i420_fit(now.data, now.stride, size.0, size.1, max).unwrap();
                let plane = |p: &[u8]| p.iter().map(|v| f64::from(*v)).collect::<Vec<_>>();
                let (gpu, cpu) = (gpu.data(), cpu.data());
                for (name, gpu, cpu) in [
                    ("밝기", gpu.0, cpu.0),
                    ("파랑", gpu.1, cpu.1),
                    ("빨강", gpu.2, cpu.2),
                ] {
                    let same = likeness(&plane(gpu), &plane(cpu));
                    println!("{max:?} {name}: {same:.1}dB");
                    assert!(same > 45.0, "{max:?} {name}: {same:.1}dB만 같음");
                }
            }
        }
    }

    /// GPU가 없어도 CPU로 바꾼 것과 똑같은 그림이 나온다.
    #[cfg(target_os = "macos")]
    #[test]
    fn without_a_gpu_the_cpu_does_it() {
        let size = (684, 444);
        let now = screen(size, letters);
        let mut fitter = Fitter::new((332, 1080));
        fitter.gpu = None;
        let small = fitter.fit(&shot(&now, size, true)).unwrap();
        let cpu = bgra_to_i420_fit(&now.0, now.1, size.0, size.1, (332, 1080)).unwrap();
        assert_eq!(small.data(), cpu.data());
    }
}
