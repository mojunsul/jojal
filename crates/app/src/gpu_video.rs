//! 받은 영상의 색을 GPU에서 바꿔 그리기.
//!
//! 영상 프레임(I420)은 밝기와 색이 따로 들어 있어 화면에 그리려면 RGBA로 바꿔야 한다. CPU에서 바꾸면
//! 1080p 한 장마다 8.3MB를 새로 쓰고, Slint가 그것을 다시 새 텍스처로 올린다. 여기서는 3.1MB인
//! 프레임을 그대로 텍스처로 올리고 색은 셰이더([`gl`])로 바꾼다. 바꾼 결과는 Slint가 빌려 쓰는 텍스처
//! 그림([`slint::BorrowedOpenGLTextureBuilder`])으로 화면 속성에 넣는다.
//!
//! OpenGL은 Slint가 화면을 그리는 동안에만 쓸 수 있다. 그래서 [`show`]는 프레임을 놓아두고 다시
//! 그려 달라고만 하고, 그리기 직전([`on_render`])에 텍스처로 옮긴다.
//!
//! GPU를 쓸 수 없으면(CPU 그리기, 오래되거나 CPU로 흉내 내는 OpenGL, 중간에 실패) [`show`]가 `false`를 돌려준다. 그러면
//! 보내는 쪽이 다음 프레임부터 예전처럼 작업 스레드에서 RGBA로 바꿔 넘긴다. 그래서 첫 장은 늘 RGBA다.

mod gl;

use std::cell::RefCell;
use std::collections::HashSet;

use jojal_core::video::{
    color_chart, write_rgba, BoxVideoBuffer, I420Buffer, VideoBuffer, YuvFrame,
};
use slint::{
    ComponentHandle, GraphicsAPI, Image, PlatformError, RenderingState, Rgba8Pixel,
    SharedPixelBuffer, Weak,
};

use crate::AppWindow;

/// 화면에 넘길 영상 한 장.
pub enum Picture {
    /// CPU에서 색을 바꾼 그림
    Rgba(SharedPixelBuffer<Rgba8Pixel>),
    /// GPU에서 색을 바꿀 프레임
    Yuv(YuvFrame),
}

impl Picture {
    /// 작업 스레드에서 부른다. GPU를 쓸 수 있으면 프레임을 그대로 두고, 아니면 여기서 RGBA로 바꾼다.
    pub fn new(buffer: BoxVideoBuffer, gpu: bool) -> Self {
        if gpu {
            Self::Yuv(YuvFrame::new(buffer))
        } else {
            let mut rgba = SharedPixelBuffer::new(buffer.width(), buffer.height());
            write_rgba(buffer.as_ref(), rgba.make_mut_bytes());
            Self::Rgba(rgba)
        }
    }
}

impl From<SharedPixelBuffer<Rgba8Pixel>> for Picture {
    fn from(rgba: SharedPixelBuffer<Rgba8Pixel>) -> Self {
        Self::Rgba(rgba)
    }
}

fn cpu_image(frame: &I420Buffer) -> Image {
    let mut rgba = SharedPixelBuffer::new(frame.width(), frame.height());
    write_rgba(frame, rgba.make_mut_bytes());
    Image::from_rgba8(rgba)
}

/// 영상이 나오는 자리. 자리마다 텍스처를 따로 둔다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// 친구가 공유한 화면
    Friend,
    /// 1080p 영상 표시 시험
    Test,
    /// 카메라 얼굴. 0번은 나, 나머지는 친구다 ([`crate::camera`]).
    Face(u8),
}

/// 얼굴 자리의 수 (나와 친구 일곱 명)
pub const FACES: usize = 8;

impl Place {
    const COUNT: usize = 2 + FACES;

    fn all() -> impl Iterator<Item = Place> {
        [Place::Friend, Place::Test]
            .into_iter()
            .chain((0..FACES as u8).map(Place::Face))
    }

    fn index(self) -> usize {
        match self {
            Place::Friend => 0,
            Place::Test => 1,
            Place::Face(i) => 2 + i as usize,
        }
    }

    fn set(self, w: &AppWindow, image: Image) {
        match self {
            Place::Friend => w.set_remote_frame(image),
            Place::Test => w.set_video_frame(image),
            Place::Face(i) => crate::camera::set_picture(w, i, image),
        }
    }
}

/// 프레임을 텍스처로 옮기는 도구. 시험에서는 OpenGL 없이 가짜를 쓴다.
trait Converter {
    /// 프레임을 그 자리의 텍스처에 RGBA로 옮기고, 그 텍스처를 가리키는 그림을 준다.
    fn convert(&mut self, place: Place, frame: &I420Buffer) -> Result<Image, String>;
    /// 텍스처를 모두 지운다.
    fn free(&mut self);
}

#[derive(Default)]
struct Screen {
    /// GPU를 쓸 수 있을 때만 있다
    converter: Option<Box<dyn Converter>>,
    /// 자리마다 다음에 그릴 때 옮길 프레임 (가장 최근 것 하나)
    waiting: [Option<YuvFrame>; Place::COUNT],
    /// 자리에 텍스처 그림이 들어가 있는지
    borrowed: [bool; Place::COUNT],
}

impl Screen {
    fn show(&mut self, w: &AppWindow, place: Place, picture: Picture) -> bool {
        let i = place.index();
        let gpu = self.converter.is_some();
        match picture {
            Picture::Yuv(frame) if gpu => {
                self.waiting[i] = Some(frame);
                // 같은 텍스처의 내용만 바뀌면 Slint는 달라진 것을 모르므로 다시 그려 달라고 한다.
                w.window().request_redraw();
            }
            Picture::Yuv(frame) => self.set_cpu(w, place, cpu_image(frame.i420())),
            Picture::Rgba(rgba) => self.set_cpu(w, place, Image::from_rgba8(rgba)),
        }
        gpu
    }

    fn set_cpu(&mut self, w: &AppWindow, place: Place, image: Image) {
        self.waiting[place.index()] = None;
        self.borrowed[place.index()] = false;
        place.set(w, image);
    }

    /// 기다리는 프레임을 텍스처로 옮긴다. 실패하면 이 장부터 CPU로 바꾼다.
    fn convert_waiting(&mut self, w: &AppWindow) {
        for place in Place::all() {
            let i = place.index();
            let Some(frame) = self.waiting[i].take() else {
                continue;
            };
            let converted = match &mut self.converter {
                Some(c) => c.convert(place, frame.i420()),
                None => Err("앞 자리에서 실패함".into()),
            };
            match converted {
                Ok(image) => {
                    self.borrowed[i] = true;
                    place.set(w, image);
                }
                Err(why) => {
                    log::warn!("GPU에서 영상 색을 바꾸지 못해 CPU로 바꿈: {why}");
                    self.set_cpu(w, place, cpu_image(frame.i420()));
                    self.stop_gpu(Some(w));
                }
            }
        }
    }

    /// 텍스처를 지운다. 지운 텍스처를 가리키는 그림이 화면 속성에 남지 않게 한다.
    fn stop_gpu(&mut self, w: Option<&AppWindow>) {
        for place in Place::all() {
            if std::mem::take(&mut self.borrowed[place.index()]) {
                if let Some(w) = w {
                    place.set(w, Image::default());
                }
            }
        }
        if let Some(mut converter) = self.converter.take() {
            converter.free();
        }
    }
}

thread_local! {
    /// 화면 스레드 전용
    static SCREEN: RefCell<Screen> = RefCell::default();
}

/// 화면 스레드에서 프레임을 화면에 넣는다. 다음 프레임도 GPU로 넘겨도 되는지를 돌려준다.
pub fn show(w: &AppWindow, place: Place, picture: Picture) -> bool {
    SCREEN.with_borrow_mut(|s| s.show(w, place, picture))
}

/// 그 자리의 그림을 치운다. 끈 카메라의 마지막 장면이 남지 않게 한다.
pub fn clear(w: &AppWindow, place: Place) {
    SCREEN.with_borrow_mut(|s| s.set_cpu(w, place, Image::default()));
}

/// 지금 GPU에서 색을 바꾸고 있는지.
pub fn is_on() -> bool {
    SCREEN.with_borrow(|s| s.converter.is_some())
}

/// Slint의 그리기 알림마다 부른다. 이 안에서만 OpenGL을 쓸 수 있다.
///
/// `force`면 CPU로 흉내 내는 OpenGL에서도 GPU 길을 쓴다 (그래픽 카드가 없는 CI의 시험용).
pub fn on_render(window: &Weak<AppWindow>, state: &RenderingState, api: &GraphicsAPI, force: bool) {
    SCREEN.with_borrow_mut(|s| match state {
        RenderingState::RenderingSetup => {
            let GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
                return;
            };
            match gl::GlConverter::new(get_proc_address, force) {
                Ok((converter, version)) => {
                    log::info!("영상 색 바꾸기: GPU ({version})");
                    s.converter = Some(Box::new(converter));
                }
                Err(why) => log::info!("영상 색 바꾸기: CPU ({why})"),
            }
        }
        RenderingState::BeforeRendering => {
            if let Some(w) = window.upgrade() {
                s.convert_waiting(&w);
            }
        }
        RenderingState::RenderingTeardown => s.stop_gpu(window.upgrade().as_ref()),
        _ => {}
    });
}

/// 색 비교용 그림을 GPU와 CPU로 한 번씩 바꿔 그리고, 화면 픽셀이 가장 크게 다른 값(0~255)을 준다.
///
/// GPU를 쓰고 있을 때만 부른다. 홀수 크기와 줄 간격이 넓은 프레임까지 본다.
pub fn color_difference(w: &AppWindow) -> Result<u8, PlatformError> {
    let mut worst = 0;
    for (width, height, padding) in [(1280, 720, 0), (333, 187, 13)] {
        let chart = || YuvFrame::new(Box::new(color_chart(width, height, padding)));
        show(w, Place::Test, Picture::Yuv(chart()));
        let gpu = w.window().take_snapshot()?;
        if !is_on() {
            return Err(PlatformError::Other("GPU를 쓰다가 실패함".into()));
        }
        let cpu = cpu_image(chart().i420());
        SCREEN.with_borrow_mut(|s| s.set_cpu(w, Place::Test, cpu));
        let cpu = w.window().take_snapshot()?;
        // 그림이 안 나온 빈 화면끼리 같다고 하지 않게, 여러 색이 있는지 먼저 본다.
        let colors: HashSet<_> = cpu.as_bytes().as_chunks::<4>().0.iter().collect();
        if colors.len() < 256 {
            return Err(PlatformError::Other("색 비교용 그림이 보이지 않음".into()));
        }
        let diff = gpu.as_bytes().iter().zip(cpu.as_bytes());
        worst = worst.max(diff.map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(255));
    }
    Ok(worst)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::testing::{on_ui, window};

    type Calls = Rc<RefCell<Vec<(Place, u32)>>>;

    /// 받은 크기의 두 배짜리 그림을 돌려주는 가짜 (CPU로 바꾼 것과 구별하려고).
    struct Fake {
        calls: Calls,
        freed: Rc<RefCell<bool>>,
        broken: bool,
    }

    impl Converter for Fake {
        fn convert(&mut self, place: Place, frame: &I420Buffer) -> Result<Image, String> {
            self.calls.borrow_mut().push((place, frame.width()));
            if self.broken {
                return Err("시험".into());
            }
            Ok(Image::from_rgba8(SharedPixelBuffer::new(
                frame.width() * 2,
                2,
            )))
        }

        fn free(&mut self) {
            *self.freed.borrow_mut() = true;
        }
    }

    fn fake(broken: bool) -> (Screen, Calls, Rc<RefCell<bool>>) {
        let (calls, freed) = (Calls::default(), Rc::default());
        let screen = Screen {
            converter: Some(Box::new(Fake {
                calls: calls.clone(),
                freed: Rc::clone(&freed),
                broken,
            })),
            ..Screen::default()
        };
        (screen, calls, freed)
    }

    fn yuv(width: u32) -> Picture {
        Picture::new(Box::new(I420Buffer::new_black(width, 2)), true)
    }

    fn widths(w: &AppWindow) -> (u32, u32) {
        (
            w.get_remote_frame().size().width,
            w.get_video_frame().size().width,
        )
    }

    #[test]
    fn worker_changes_colors_only_without_gpu() {
        let frame = || Box::new(I420Buffer::new_black(4, 2));
        assert!(matches!(Picture::new(frame(), true), Picture::Yuv(_)));
        let Picture::Rgba(rgba) = Picture::new(frame(), false) else {
            panic!("RGBA여야 함");
        };
        assert_eq!((rgba.width(), rgba.height()), (4, 2));
        assert_eq!(rgba.as_bytes()[..4], [0, 0, 0, 255]);
    }

    #[test]
    fn without_gpu_frames_are_still_shown() {
        on_ui(|| {
            let w = window();
            let mut s = Screen::default();
            assert!(!s.show(&w, Place::Friend, yuv(4)));
            assert_eq!(widths(&w), (4, 0));
            assert!(!s.show(
                &w,
                Place::Test,
                Picture::new(Box::new(I420Buffer::new_black(6, 2)), false)
            ));
            assert_eq!(widths(&w), (4, 6));
        });
    }

    #[test]
    fn gpu_converts_the_newest_frame_when_drawing() {
        on_ui(|| {
            let w = window();
            let (mut s, calls, _) = fake(false);
            assert!(s.show(&w, Place::Friend, yuv(2)));
            assert!(s.show(&w, Place::Friend, yuv(4)));
            assert!(s.show(&w, Place::Test, yuv(6)));
            assert_eq!(widths(&w), (0, 0), "그리기 전에는 옮기지 않는다");
            s.convert_waiting(&w);
            assert_eq!(*calls.borrow(), [(Place::Friend, 4), (Place::Test, 6)]);
            assert_eq!(widths(&w), (8, 12));
            s.convert_waiting(&w);
            assert_eq!(
                calls.borrow().len(),
                2,
                "새 프레임이 없으면 다시 올리지 않는다"
            );
        });
    }

    #[test]
    fn a_cpu_picture_replaces_a_waiting_frame() {
        on_ui(|| {
            let w = window();
            let (mut s, calls, _) = fake(false);
            s.show(&w, Place::Friend, yuv(2));
            assert!(s.show(&w, Place::Friend, SharedPixelBuffer::new(10, 2).into()));
            s.convert_waiting(&w);
            assert!(calls.borrow().is_empty());
            assert_eq!(widths(&w), (10, 0));
        });
    }

    #[test]
    fn gpu_failure_falls_back_with_the_same_frame() {
        on_ui(|| {
            let w = window();
            let (mut s, calls, freed) = fake(true);
            s.show(&w, Place::Friend, yuv(4));
            s.show(&w, Place::Test, yuv(6));
            s.convert_waiting(&w);
            assert_eq!(widths(&w), (4, 6), "실패한 장도 CPU로 바꿔 보여 준다");
            assert_eq!(calls.borrow().len(), 1, "한 번 실패하면 더 해 보지 않는다");
            assert!(*freed.borrow());
            assert!(!s.show(&w, Place::Friend, yuv(8)), "다음부터 CPU로 받는다");
            assert_eq!(widths(&w), (8, 6));
        });
    }

    #[test]
    fn failure_also_clears_the_other_place() {
        on_ui(|| {
            let w = window();
            let (mut s, _, _) = fake(false);
            s.show(&w, Place::Test, yuv(6));
            s.convert_waiting(&w);
            assert_eq!(widths(&w), (0, 12));
            let (broken, _, _) = fake(true);
            s.converter = broken.converter;
            s.show(&w, Place::Friend, yuv(4));
            s.convert_waiting(&w);
            assert_eq!(widths(&w), (4, 0), "지운 텍스처를 가리키지 않는다");
        });
    }

    #[test]
    fn closing_leaves_no_borrowed_texture() {
        on_ui(|| {
            let w = window();
            let (mut s, _, freed) = fake(false);
            s.show(&w, Place::Friend, yuv(4));
            s.convert_waiting(&w);
            s.show(&w, Place::Test, SharedPixelBuffer::new(10, 2).into());
            s.stop_gpu(Some(&w));
            assert_eq!(widths(&w), (0, 10), "CPU 그림은 그대로 둔다");
            assert!(*freed.borrow() && s.converter.is_none());
        });
    }
}
