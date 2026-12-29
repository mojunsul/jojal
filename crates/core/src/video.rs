//! 영상 프레임 도우미.
//!
//! - [`TestPattern`]: 1080p 같은 큰 시험 영상을 빠르게 만든다. 2단계에서 UI가 영상을 얼마나 매끄럽게
//!   그리는지 잴 때, 3단계 화면 공유가 생기기 전까지 실제 영상 대신 쓴다.
//! - [`write_rgba`]: libwebrtc가 준 영상 프레임(I420 등)을 UI가 그릴 수 있는 RGBA 바이트로 바꾼다.
//!   3단계에서 상대 화면 공유를 받으면 같은 함수로 바꿔서 UI에 넘긴다.
//! - [`loopback`]: 시험 영상을 이 컴퓨터 안의 연결 두 개로 실제로 압축해서 보내고 받아 푼다.
//!   3단계에서 받는 쪽이 하는 일(복호화와 변환)을 미리 재 볼 수 있다.

pub mod loopback;

use libwebrtc::native::yuv_helper;
pub use libwebrtc::video_frame::{BoxVideoBuffer, BoxVideoFrame, I420Buffer, VideoBuffer};

/// RGBA 한 픽셀의 바이트 수.
pub const RGBA_BYTES: usize = 4;

/// `width`×`height` RGBA 이미지에 필요한 바이트 수.
pub fn rgba_len(width: u32, height: u32) -> usize {
    width as usize * height as usize * RGBA_BYTES
}

/// 영상 프레임을 RGBA(메모리 순서 R, G, B, A) 바이트로 바꿔 `dst`에 쓴다.
///
/// `dst`는 정확히 [`rgba_len`]만큼이어야 한다. I420이면 libyuv로 바로 바꾸고,
/// 다른 형식(하드웨어 디코더가 준 프레임 등)이면 먼저 I420으로 바꾼 뒤 변환한다.
pub fn write_rgba(buffer: &dyn VideoBuffer, dst: &mut [u8]) {
    let (w, h) = (buffer.width(), buffer.height());
    assert_eq!(dst.len(), rgba_len(w, h), "RGBA 버퍼 크기가 프레임과 다름");
    match buffer.as_i420() {
        Some(i420) => i420_to_rgba(i420, dst),
        None => i420_to_rgba(&buffer.to_i420(), dst),
    }
}

fn i420_to_rgba(src: &I420Buffer, dst: &mut [u8]) {
    let (w, h) = (src.width(), src.height());
    let (sy, su, sv) = src.strides();
    let (y, u, v) = src.data();
    // libyuv 이름의 "ABGR"은 32비트 값 기준이라, 메모리에는 R, G, B, A 순서로 놓인다.
    yuv_helper::i420_to_abgr(
        y,
        sy,
        u,
        su,
        v,
        sv,
        dst,
        w * RGBA_BYTES as u32,
        w as i32,
        h as i32,
    );
}

/// 색을 바꾸기 전 영상 한 장 (밝기 판 하나, 반 크기 색 판 둘).
///
/// GPU에서 색을 바꿀 때 RGBA 대신 이대로 넘긴다. 1080p면 RGBA 8.3MB 대신 3.1MB다.
pub struct YuvFrame(BoxVideoBuffer);

impl YuvFrame {
    /// I420이면 복사하지 않고 그대로 쓰고, 다른 형식이면 I420으로 바꾼다.
    pub fn new(buffer: BoxVideoBuffer) -> Self {
        if buffer.as_i420().is_some() {
            Self(buffer)
        } else {
            Self(Box::new(buffer.to_i420()))
        }
    }

    pub fn i420(&self) -> &I420Buffer {
        self.0.as_i420().expect("new에서 I420으로 맞춤")
    }
}

/// 색 비교용 그림: 밝기 32단계와 색 16×16가지를 칸마다 다르게 담는다.
///
/// 줄 끝에 `padding` 바이트를 더 두고 눈에 띄는 값으로 채워, 줄 간격을 잘못 읽으면 바로 드러난다.
pub fn color_chart(width: u32, height: u32, padding: u32) -> I420Buffer {
    let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
    let mut chart =
        I420Buffer::with_strides(width, height, width + padding, cw + padding, cw + padding);
    let (sy, su, sv) = chart.strides();
    let (y, u, v) = chart.data_mut();
    y.fill(235);
    u.fill(255);
    v.fill(0);
    for row in 0..height {
        for x in 0..width {
            // 가로로 한 바퀴에 0..=255 (영상 밝기 범위 16..=235 밖도 넣는다)
            y[(row * sy + x) as usize] = ((x / 4 + row / 8) % 32 * 255 / 31) as u8;
        }
    }
    for row in 0..ch {
        for x in 0..cw {
            u[(row * su + x) as usize] = (x * 16 / cw * 17) as u8;
            v[(row * sv + x) as usize] = (row * 16 / ch * 17) as u8;
        }
    }
    chart
}

/// 움직이는 시험 영상.
///
/// 대각선 줄무늬가 흐르고, 흰 상자가 좌우로 오가며, 위쪽 줄에 프레임 번호가 2진수 칸으로 찍힌다.
/// 화면이 끊기면 상자가 튀는 것이 눈에 보이고, 프레임 번호 칸으로 건너뛴 프레임을 셀 수 있다.
/// 한 줄씩 미리 만든 그러데이션을 복사하는 방식이라 1080p도 프레임당 1ms 안팎으로 만든다.
pub struct TestPattern {
    width: u32,
    height: u32,
    frame: u64,
    /// 가로 그러데이션 두 바퀴 (오프셋을 주고 잘라 쓰기 위해)
    ramp: Vec<u8>,
}

/// 프레임 번호를 찍는 칸 하나의 크기 (픽셀).
const COUNTER_CELL: u32 = 24;
/// 프레임 번호 칸 수 (비트 수).
const COUNTER_BITS: u32 = 16;
/// 움직이는 상자 크기 (짧은 변 대비 비율의 역수).
const BOX_DIV: u32 = 7;

impl TestPattern {
    /// 새 시험 영상. 너비와 높이는 2의 배수여야 한다 (I420 색 정보가 2×2마다 하나라서).
    pub fn new(width: u32, height: u32) -> Self {
        assert!(
            width >= 64 && height >= 64,
            "시험 영상은 64×64 이상이어야 함"
        );
        assert!(
            width % 2 == 0 && height % 2 == 0,
            "너비와 높이는 2의 배수여야 함"
        );
        let w = width as usize;
        let ramp = (0..w * 2)
            .map(|x| {
                // 16..235 (영상 밝기 범위) 안에서 오르내리는 삼각파
                let t = (x % w) as f32 / w as f32;
                let tri = if t < 0.5 { t * 2.0 } else { 2.0 - t * 2.0 };
                (16.0 + tri * 160.0) as u8
            })
            .collect();
        Self {
            width,
            height,
            frame: 0,
            ramp,
        }
    }

    /// 지금까지 만든 프레임 수.
    pub fn frames_made(&self) -> u64 {
        self.frame
    }

    /// 다음 프레임을 새 I420 버퍼로 만든다.
    pub fn next_frame(&mut self) -> I420Buffer {
        let mut buf = I420Buffer::new(self.width, self.height);
        self.fill(&mut buf);
        buf
    }

    /// 다음 프레임을 주어진 버퍼에 그린다. 버퍼 크기는 시험 영상과 같아야 한다.
    pub fn fill(&mut self, buf: &mut I420Buffer) {
        assert_eq!((buf.width(), buf.height()), (self.width, self.height));
        let n = self.frame;
        self.frame += 1;
        let (w, h) = (self.width as usize, self.height as usize);
        let (sy, su, sv) = buf.strides();
        let (sy, su, sv) = (sy as usize, su as usize, sv as usize);
        let (y_plane, u_plane, v_plane) = buf.data_mut();

        // 밝기: 줄마다 오프셋을 달리한 그러데이션 = 흐르는 대각선 줄무늬
        let shift = (n as usize * 12) % w;
        for row in 0..h {
            let off = (shift + row / 2) % w;
            y_plane[row * sy..row * sy + w].copy_from_slice(&self.ramp[off..off + w]);
        }
        // 색: 천천히 바뀌는 단색
        let phase = (n % 360) as f32 * std::f32::consts::PI / 180.0;
        let u_val = (128.0 + 40.0 * phase.cos()) as u8;
        let v_val = (128.0 + 40.0 * phase.sin()) as u8;
        let (cw, ch) = (w / 2, h / 2);
        for row in 0..ch {
            u_plane[row * su..row * su + cw].fill(u_val);
            v_plane[row * sv..row * sv + cw].fill(v_val);
        }

        // 흰 상자: 좌우로 왕복 (2초에 한 번 꼴, 30fps 기준)
        let side = (w.min(h) / BOX_DIV as usize) & !1;
        let travel = w - side;
        let pos = (n as usize * 16) % (travel * 2);
        let x0 = (if pos < travel { pos } else { travel * 2 - pos }) & !1;
        let y0 = ((h - side) / 2) & !1;
        for row in y0..y0 + side {
            y_plane[row * sy + x0..row * sy + x0 + side].fill(235);
        }
        for row in y0 / 2..(y0 + side) / 2 {
            u_plane[row * su + x0 / 2..row * su + (x0 + side) / 2].fill(128);
            v_plane[row * sv + x0 / 2..row * sv + (x0 + side) / 2].fill(128);
        }

        // 위쪽 줄: 프레임 번호 16비트 (켜진 비트는 흰 칸, 꺼진 비트는 검은 칸)
        let cell = COUNTER_CELL as usize;
        let bits = (COUNTER_BITS as usize).min(w / cell);
        for bit in 0..bits {
            let on = (n >> bit) & 1 == 1;
            let val = if on { 235 } else { 16 };
            let x0 = bit * cell;
            for row in 0..cell.min(h) {
                y_plane[row * sy + x0..row * sy + x0 + cell].fill(val);
            }
            for row in 0..(cell / 2).min(ch) {
                u_plane[row * su + x0 / 2..row * su + (x0 + cell) / 2].fill(128);
                v_plane[row * sv + x0 / 2..row * sv + (x0 + cell) / 2].fill(128);
            }
        }
    }

    /// RGBA로 바꾼 프레임에서 위쪽 칸에 찍힌 프레임 번호를 읽는다 (16비트까지).
    ///
    /// 압축을 거친 프레임도 칸이 커서 대개 읽힌다. 읽지 못하면 `None`.
    pub fn read_counter(rgba: &[u8], width: u32, height: u32) -> Option<u16> {
        read_cells(width, height, |x, y| {
            let i = (y * width as usize + x) * RGBA_BYTES;
            let lum = (rgba[i] as u32 + rgba[i + 1] as u32 + rgba[i + 2] as u32) / 3;
            match lum {
                0..=60 => Some(false),
                200..=255 => Some(true),
                _ => None,
            }
        })
    }

    /// 색을 바꾸지 않은 프레임에서 번호를 읽는다. 기준은 [`Self::read_counter`]와 같은 밝기다.
    pub fn read_counter_i420(frame: &I420Buffer) -> Option<u16> {
        let (luma, _, _) = frame.data();
        let stride = frame.strides().0 as usize;
        read_cells(frame.width(), frame.height(), |x, y| {
            // RGB 0..=60, 200..=255에 맞는 영상 밝기 (16이 검정, 235가 흰색)
            match luma[y * stride + x] {
                0..=67 => Some(false),
                188..=255 => Some(true),
                _ => None,
            }
        })
    }
}

/// 바탕 화면 위에서 글자가 가득한 창을 이리저리 끄는 시험 영상.
///
/// [`TestPattern`]은 부드러운 줄무늬라 압축이 쉽다. 실제로 화면 전체를 공유하며 창을 옮기면 글자와
/// 창 테두리가 한꺼번에 움직이고, 창이 지나간 자리에는 가려졌던 바탕이 새로 나온다. 인코더에 그런
/// 부담을 늘 똑같이 주려고 난수 없이 만든다. 배경과 창은 한 번만 그리고 장마다 복사한다.
pub struct MovingWindow {
    desktop: I420Buffer,
    window: I420Buffer,
    frame: u64,
    fps: u32,
}

/// 창이 도는 길을 한 바퀴 도는 시간 (초). 1080p에서 가장 빠를 때 1초에 1500픽셀쯤 움직인다.
const DRAG_LAP_SECS: f64 = 2.4;

impl MovingWindow {
    /// `fps`는 1초에 부를 장 수. 창은 fps와 상관없이 같은 빠르기로 움직인다.
    pub fn new(width: u32, height: u32, fps: u32) -> Self {
        assert!(
            width >= 64 && height >= 64 && width % 2 == 0 && height % 2 == 0,
            "시험 영상은 64×64 이상의 짝수 크기여야 함"
        );
        let mut desktop = I420Buffer::new(width, height);
        paint_wallpaper(&mut desktop);
        let (ww, wh) = ((width * 3 / 5) & !1, (height * 3 / 5) & !1);
        // 뒤에 가려졌다 나타나는 창 하나
        let mut behind = I420Buffer::new((width / 2) & !1, (height / 2) & !1);
        paint_text_window(&mut behind, 7);
        paste(
            &behind,
            &mut desktop,
            (width * 2 / 5) & !1,
            (height / 3) & !1,
        );
        let mut window = I420Buffer::new(ww, wh);
        paint_text_window(&mut window, 3);
        Self {
            desktop,
            window,
            frame: 0,
            fps: fps.max(1),
        }
    }

    /// 다음 프레임을 새 I420 버퍼로 만든다.
    pub fn next_frame(&mut self) -> I420Buffer {
        let out = self.now();
        self.frame += 1;
        out
    }

    /// 지금 모습. 창을 옮기지 않으므로 몇 번을 불러도 같다.
    pub fn now(&self) -> I420Buffer {
        let mut out = I420Buffer::new(self.desktop.width(), self.desktop.height());
        paste(&self.desktop, &mut out, 0, 0);
        let (x, y) = self.position();
        paste(&self.window, &mut out, x, y);
        out
    }

    /// 지금 창의 왼쪽 위 (짝수로 맞춤). 가로와 세로를 다른 빠르기로 오가서 여러 방향으로 움직인다.
    fn position(&self) -> (u32, u32) {
        let t = self.frame as f64 / self.fps as f64 / DRAG_LAP_SECS * std::f64::consts::TAU;
        let at = |room: u32, phase: f64| ((room as f64 * (0.5 + 0.5 * phase.sin())) as u32) & !1;
        (
            at(self.desktop.width() - self.window.width(), t * 1.5),
            at(self.desktop.height() - self.window.height(), t * 2.5),
        )
    }
}

/// 자리마다 늘 같은 값을 주는 해시 (시험 영상의 무늬용).
fn hash(x: u32, y: u32) -> u32 {
    let mut v = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77);
    v ^= v >> 15;
    v = v.wrapping_mul(0x2C1B_3C6D);
    v ^ (v >> 13)
}

/// 사진 같은 바탕: 넓은 명암에 잔무늬를 얹는다.
fn paint_wallpaper(buf: &mut I420Buffer) {
    let (w, h) = (buf.width(), buf.height());
    let (sy, su, sv) = buf.strides();
    let (y, u, v) = buf.data_mut();
    for row in 0..h {
        for x in 0..w {
            let wide = (x as f32 / 97.0).sin() * 24.0 + (row as f32 / 61.0).cos() * 24.0;
            let grain = (hash(x / 2, row / 2) % 17) as f32 - 8.0;
            y[(row * sy + x) as usize] = (110.0 + wide + grain) as u8;
        }
    }
    for row in 0..h / 2 {
        for x in 0..w / 2 {
            u[(row * su + x) as usize] = 118 + ((x / 40) % 20) as u8;
            v[(row * sv + x) as usize] = 118 + ((row / 40) % 20) as u8;
        }
    }
}

/// 제목 줄과 글줄이 있는 흰 창. 글자는 2픽셀 획으로 된 7×11 칸 무늬다.
fn paint_text_window(buf: &mut I420Buffer, seed: u32) {
    const TITLE: u32 = 32;
    const LINE: u32 = 18;
    let (w, h) = (buf.width(), buf.height());
    let (sy, su, sv) = buf.strides();
    let (y, u, v) = buf.data_mut();
    for row in 0..h {
        for x in 0..w {
            let edge = x < 2 || row < 2 || x + 2 >= w || row + 2 >= h;
            let luma = if edge {
                60
            } else if row < TITLE {
                200
            } else {
                let (line, inside) = ((row - TITLE) / LINE, (row - TITLE) % LINE);
                let (column, stroke) = (x / 8, x % 8);
                // 줄 길이를 다르게, 낱말 사이는 비운다
                let ends = w / 8 * (5 + hash(line, seed) % 5) / 10;
                let blank = column < 2 || column > ends || hash(column, line ^ seed) % 6 == 0;
                let ink = (3..14).contains(&inside)
                    && stroke < 7
                    && hash(column * 8 + stroke / 2, line * 64 + inside / 2 + seed) % 5 < 2;
                if ink && !blank {
                    30
                } else {
                    232
                }
            };
            y[(row * sy + x) as usize] = luma;
        }
    }
    for row in 0..h / 2 {
        for x in 0..w / 2 {
            let title = row * 2 < TITLE;
            u[(row * su + x) as usize] = if title { 140 } else { 128 };
            v[(row * sv + x) as usize] = if title { 116 } else { 128 };
        }
    }
}

/// `src`를 `dst`의 (`x`, `y`)에 그대로 얹는다. 자리는 짝수이고 `dst` 안에 들어가야 한다.
fn paste(src: &I420Buffer, dst: &mut I420Buffer, x: u32, y: u32) {
    let (w, h) = (src.width() as usize, src.height() as usize);
    let (x, y) = (x as usize, y as usize);
    let (from, to) = (src.strides(), dst.strides());
    let (sy, su, sv) = src.data();
    let (dy, du, dv) = dst.data_mut();
    let copy =
        |s: &[u8], ss: u32, d: &mut [u8], ds: u32, w: usize, h: usize, x: usize, y: usize| {
            for row in 0..h {
                let (a, b) = (row * ss as usize, (y + row) * ds as usize + x);
                d[b..b + w].copy_from_slice(&s[a..a + w]);
            }
        };
    copy(sy, from.0, dy, to.0, w, h, x, y);
    copy(su, from.1, du, to.1, w / 2, h / 2, x / 2, y / 2);
    copy(sv, from.2, dv, to.2, w / 2, h / 2, x / 2, y / 2);
}

/// 카메라 앞에 앉은 사람을 흉내 낸 시험 영상.
///
/// 바탕은 가만히 있고, 얼굴 자리의 둥근 덩어리가 천천히 흔들리며, 화면 전체에 카메라 센서처럼 잔잔한
/// 잡음이 낀다. 글자가 가득한 [`MovingWindow`]보다 진짜 카메라에 가까워서, 카메라를 보내는 데 드는
/// 비트레이트와 CPU를 잴 때 쓴다. 난수 없이 만들어 늘 같다.
pub struct FacePattern {
    width: u32,
    height: u32,
    frame: u64,
    fps: u32,
    tint: (u8, u8),
    /// 밝기에 더할 잡음. 장마다 다른 자리부터 잘라 쓴다.
    grain: Vec<i8>,
}

/// 사람마다 다른 바탕색 (U, V). 시험 영상이나 화면에는 없는 색으로 골랐다.
fn tint(person: u8) -> (u8, u8) {
    let u = [76, 100, 152, 176][(person % 4) as usize];
    let v = [74, 182][(person / 4 % 2) as usize];
    (u, v)
}

/// 얼굴이 한 번 흔들렸다 돌아오는 시간 (초).
const SWAY_SECS: f64 = 3.0;

impl FacePattern {
    /// `person`(0~7)이 다르면 색이 다르다. 누구의 카메라인지 받은 쪽에서 구별할 수 있다
    /// ([`Self::person_of`]).
    pub fn new(width: u32, height: u32, fps: u32, person: u8) -> Self {
        assert!(
            width >= 64 && height >= 64 && width % 2 == 0 && height % 2 == 0,
            "시험 영상은 64×64 이상의 짝수 크기여야 함"
        );
        Self {
            width,
            height,
            frame: 0,
            fps: fps.max(1),
            tint: tint(person),
            grain: (0..width + 997)
                .map(|x| (hash(x, 5) % 7) as i8 - 3)
                .collect(),
        }
    }

    /// 다음 프레임을 새 I420 버퍼로 만든다.
    pub fn next_frame(&mut self) -> I420Buffer {
        let (w, h) = (self.width as usize, self.height as usize);
        let turn = self.frame as f64 / self.fps as f64 / SWAY_SECS * std::f64::consts::TAU;
        let number = self.frame as u32;
        self.frame += 1;
        // 얼굴: 세로로 긴 타원
        let (rx, ry) = (h as f64 * 0.22, h as f64 * 0.3);
        let cx = w as f64 / 2.0 + turn.sin() * h as f64 * 0.05;
        let cy = h as f64 / 2.0 + (turn * 2.0).sin() * h as f64 * 0.015;

        let mut out = I420Buffer::new(self.width, self.height);
        let (sy, su, sv) = out.strides();
        let (y, u, v) = out.data_mut();
        for row in 0..h {
            let across = (row as f64 - cy) / ry;
            let half = if across.abs() < 1.0 {
                rx * (1.0 - across * across).sqrt()
            } else {
                0.0
            };
            let face = (cx - half) as usize..(cx + half) as usize;
            let shift = (hash(row as u32, number) % 997) as usize;
            let line = &mut y[row * sy as usize..][..w];
            for (x, (p, grain)) in line.iter_mut().zip(&self.grain[shift..]).enumerate() {
                let base = if face.contains(&x) {
                    // 볼에서 턱으로 갈수록 조금 어둡다
                    185 - (across * 12.0) as i16
                } else {
                    // 창에서 빛이 드는 방
                    70 + (x * 40 / w) as i16 + (row * 12 / h) as i16
                };
                *p = (base + *grain as i16) as u8;
            }
        }
        for row in 0..h / 2 {
            u[row * su as usize..][..w / 2].fill(self.tint.0);
            v[row * sv as usize..][..w / 2].fill(self.tint.1);
        }
        out
    }

    /// 받은 영상이 몇 번째 사람의 것인지. 이 시험 영상이 아니면 `None`.
    pub fn person_of(frame: &I420Buffer) -> Option<u8> {
        let (_, su, sv) = frame.strides();
        let (_, u, v) = frame.data();
        // 왼쪽 아래 구석의 색 (압축으로 조금 달라진다)
        let side = 8.min(frame.width() / 2).min(frame.height() / 2) as usize;
        let from = (frame.height() / 2) as usize - side;
        let mean = |plane: &[u8], stride: u32| {
            let sum: u32 = (from..from + side)
                .flat_map(|row| &plane[row * stride as usize..][..side])
                .map(|p| *p as u32)
                .sum();
            (sum / (side * side) as u32) as u8
        };
        let seen = (mean(u, su), mean(v, sv));
        // 작게 압축하면 색이 꽤 달라진다. 사람끼리는 24 넘게 떨어져 있다.
        const NEAR: u8 = 10;
        (0..8).find(|person| {
            let (u, v) = tint(*person);
            seen.0.abs_diff(u) <= NEAR && seen.1.abs_diff(v) <= NEAR
        })
    }
}

/// 번호 칸 가운데마다 켜졌는지 물어 번호를 만든다.
fn read_cells(
    width: u32,
    height: u32,
    is_on: impl Fn(usize, usize) -> Option<bool>,
) -> Option<u16> {
    if width < COUNTER_CELL * COUNTER_BITS || height < COUNTER_CELL {
        return None;
    }
    let cell = COUNTER_CELL as usize;
    (0..COUNTER_BITS as usize).try_fold(0, |value, bit| {
        let on = is_on(bit * cell + cell / 2, cell / 2)?;
        Some(value | (on as u16) << bit)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn pattern_converts_to_rgba_and_counter_reads_back() {
        let mut p = TestPattern::new(1920, 1080);
        let mut rgba = vec![0u8; rgba_len(1920, 1080)];
        for expected in 0..5u16 {
            let frame = p.next_frame();
            write_rgba(&frame, &mut rgba);
            assert_eq!(TestPattern::read_counter(&rgba, 1920, 1080), Some(expected));
        }
        // 알파는 항상 불투명
        assert!(rgba.chunks_exact(4).all(|px| px[3] == 255));
    }

    #[test]
    fn the_window_is_dragged_around_the_whole_desktop() {
        let mut m = MovingWindow::new(1280, 720, 30);
        let (room_x, room_y) = (1280 - m.window.width(), 720 - m.window.height());
        let mut seen: Vec<(u32, u32)> = vec![];
        for _ in 0..30 * 5 {
            let at = m.position();
            assert!(at.0 <= room_x && at.1 <= room_y && at.0 % 2 == 0 && at.1 % 2 == 0);
            let frame = m.next_frame();
            assert_eq!((frame.width(), frame.height()), (1280, 720));
            // 창 자리에는 창이, 창 밖에는 바탕이 그대로 있다
            let (y, stride) = (frame.data().0, frame.strides().0 as usize);
            let (from, ws) = (m.window.data().0, m.window.strides().0 as usize);
            let w = m.window.width() as usize;
            let row = 100;
            let start = (at.1 as usize + row) * stride + at.0 as usize;
            assert_eq!(y[start..start + w], from[row * ws..row * ws + w]);
            if at.1 > 0 {
                assert_eq!(y[..1280], m.desktop.data().0[..1280]);
            }
            seen.push(at);
        }
        let span = |v: Vec<u32>| (*v.iter().min().unwrap(), *v.iter().max().unwrap());
        let xs = span(seen.iter().map(|p| p.0).collect());
        let ys = span(seen.iter().map(|p| p.1).collect());
        assert!(xs.0 < room_x / 10 && xs.1 > room_x * 9 / 10, "{xs:?}");
        assert!(ys.0 < room_y / 10 && ys.1 > room_y * 9 / 10, "{ys:?}");
    }

    #[test]
    fn the_window_moves_at_the_same_speed_at_any_fps() {
        let (mut slow, mut fast) = (
            MovingWindow::new(640, 360, 30),
            MovingWindow::new(640, 360, 60),
        );
        for _ in 0..20 {
            assert_eq!(slow.position(), fast.position());
            slow.next_frame();
            fast.next_frame();
            fast.next_frame();
        }
        // 늘 같은 그림이라 잰 값을 견줄 수 있다
        let mut again = MovingWindow::new(640, 360, 30);
        let mut first = MovingWindow::new(640, 360, 30);
        assert_eq!(first.next_frame().data().0, again.next_frame().data().0);
    }

    #[test]
    fn box_moves_between_frames() {
        let mut p = TestPattern::new(640, 360);
        let a = p.next_frame();
        let b = p.next_frame();
        assert_ne!(a.data().0, b.data().0, "프레임마다 그림이 바뀌어야 함");
    }

    #[test]
    fn making_1080p_frames_is_cheap() {
        let mut p = TestPattern::new(1920, 1080);
        let mut buf = I420Buffer::new(1920, 1080);
        let mut rgba = vec![0u8; rgba_len(1920, 1080)];
        let start = Instant::now();
        for _ in 0..30 {
            p.fill(&mut buf);
            write_rgba(&buf, &mut rgba);
        }
        let per_frame = start.elapsed() / 30;
        println!("1080p 시험 영상 만들기 + RGBA 변환: 프레임당 {per_frame:?}");
        // 디버그 빌드에서도 넉넉히 통과할 기준 (30fps면 프레임당 33ms)
        assert!(per_frame.as_millis() < 200, "너무 느림: {per_frame:?}");
    }

    fn rgba_of(frame: &I420Buffer) -> Vec<u8> {
        let mut rgba = vec![0u8; rgba_len(frame.width(), frame.height())];
        write_rgba(frame, &mut rgba);
        rgba
    }

    #[test]
    fn colors_come_out_in_red_green_blue_order() {
        let mut frame = I420Buffer::new(4, 2);
        // 영상 규격(BT.601)의 빨강
        let (y, u, v) = frame.data_mut();
        y.fill(82);
        u.fill(90);
        v.fill(240);
        let rgba = rgba_of(&frame);
        assert_eq!(rgba.len(), 4 * 2 * 4);
        for px in rgba.chunks_exact(4) {
            assert!(px[0] > 230 && px[1] < 25 && px[2] < 25, "{px:?}");
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    #[should_panic(expected = "RGBA 버퍼 크기")]
    fn wrong_buffer_size_is_caught() {
        write_rgba(&I420Buffer::new_black(4, 4), &mut [0; 60]);
    }

    /// 상자 가운데 줄에서 흰 부분의 시작과 길이, 위아래 끝.
    fn find_box(frame: &I420Buffer) -> (usize, usize, usize, usize) {
        let (w, h) = (frame.width() as usize, frame.height() as usize);
        let stride = frame.strides().0 as usize;
        let y = frame.data().0;
        let row = &y[h / 2 * stride..h / 2 * stride + w];
        let x0 = row.iter().position(|p| *p == 235).unwrap();
        let side = row.iter().filter(|p| **p == 235).count();
        // 번호 칸(위 24줄)은 빼고 본다
        let column: Vec<usize> = (24..h).filter(|r| y[r * stride + x0] == 235).collect();
        (x0, side, column[0], column.len())
    }

    #[test]
    fn box_goes_right_then_comes_back() {
        // 640×360: 상자는 360/7=51 → 50, 다닐 수 있는 길은 590, 한 장에 16씩
        let mut p = TestPattern::new(640, 360);
        let boxes: Vec<_> = (0..76).map(|_| find_box(&p.next_frame())).collect();
        assert_eq!(boxes[0], (0, 50, 154, 50));
        assert_eq!(boxes[1].0, 16);
        assert_eq!(boxes[36].0, 576);
        // 37번째: 592는 오른쪽 끝(590)을 넘으므로 588로 돌아온다
        assert_eq!(boxes[37].0, 588);
        assert_eq!(boxes[38].0, 572);
        assert_eq!(boxes[73].0, 12);
        // 한 바퀴(1180)를 돌면 다시 오른쪽으로
        assert_eq!(boxes[74].0, 4);
        assert_eq!(boxes[75].0, 20);
        assert!(boxes.iter().all(|b| (b.1, b.2, b.3) == (50, 154, 50)));
    }

    #[test]
    fn background_flows_and_changes_color() {
        let mut p = TestPattern::new(640, 360);
        assert_eq!(p.frames_made(), 0);
        let frames: Vec<_> = (0..91).map(|_| p.next_frame()).collect();
        assert_eq!(p.frames_made(), 91);
        let luma =
            |f: &I420Buffer, x: usize, row: usize| f.data().0[row * f.strides().0 as usize + x];
        // 가운데가 가장 밝고 양 끝이 어두운 그러데이션이 아래로 갈수록 왼쪽으로 밀린다
        assert_eq!(luma(&frames[0], 320 - 50, 100), 176);
        assert!((16..=17).contains(&luma(&frames[0], 640 - 50, 100)));
        assert_eq!(luma(&frames[0], 160 - 50, 100), 96);
        assert_eq!(luma(&frames[0], 480 - 50, 100), 96);
        // 프레임마다 12칸씩 더
        assert_eq!(luma(&frames[1], 320 - 50 - 12, 100), 176);
        // 색은 1도씩 돈다 (0도: U가 가장 큼, 90도: V가 가장 큼)
        let chroma = |f: &I420Buffer| {
            let (_, u, v) = f.data();
            let (_, su, sv) = f.strides();
            (u[179 * su as usize + 300], v[179 * sv as usize + 300])
        };
        assert_eq!(chroma(&frames[0]), (168, 128));
        let (u, v) = chroma(&frames[90]);
        assert!((127..=128).contains(&u) && v == 168, "{u},{v}");
        // 상자와 번호 칸은 색이 없는 흰색·검정이다
        for f in &frames[..3] {
            let (x0, side, y0, _) = find_box(f);
            let (_, u, v) = f.data();
            let (_, su, sv) = f.strides();
            for (x, y) in [(x0, y0), (x0 + side - 2, y0 + side - 2), (0, 0), (382, 22)] {
                assert_eq!(u[y / 2 * su as usize + x / 2], 128, "({x},{y})");
                assert_eq!(v[y / 2 * sv as usize + x / 2], 128, "({x},{y})");
            }
        }
    }

    #[test]
    fn counter_uses_all_sixteen_bits() {
        let mut p = TestPattern::new(640, 360);
        for n in [0x1234u64, 0xa5a5, 0xffff, 0x1_0002] {
            p.frame = n;
            let rgba = rgba_of(&p.next_frame());
            assert_eq!(
                TestPattern::read_counter(&rgba, 640, 360),
                Some(n as u16),
                "{n:#x}"
            );
        }
    }

    #[test]
    fn counter_is_not_guessed() {
        let mut p = TestPattern::new(384, 64);
        let mut rgba = rgba_of(&p.next_frame());
        assert_eq!(TestPattern::read_counter(&rgba, 384, 64), Some(0));
        // 칸이 다 들어가지 않는 크기
        assert_eq!(TestPattern::read_counter(&rgba, 383, 64), None);
        assert_eq!(TestPattern::read_counter(&rgba, 384, 23), None);
        assert_eq!(TestPattern::read_counter(&rgba, 384, 24), Some(0));
        // 셋째 칸이 흰색도 검은색도 아니면 읽지 않는다
        let at = (12 * 384 + 2 * 24 + 12) * 4;
        for (color, read) in [
            ([60, 60, 60], Some(0)),
            ([61, 61, 61], None),
            ([199, 199, 199], None),
            ([200, 200, 200], Some(4)),
            ([255, 0, 0], None),
            ([0, 255, 0], None),
            ([0, 0, 255], None),
        ] {
            rgba[at..at + 3].copy_from_slice(&color);
            assert_eq!(TestPattern::read_counter(&rgba, 384, 64), read, "{color:?}");
        }
    }

    #[test]
    fn background_color_changes_slowly() {
        let mut p = TestPattern::new(64, 64);
        let colors: Vec<(u8, u8)> = (0..271)
            .map(|_| {
                let frame = p.next_frame();
                let (_, u, v) = frame.data();
                // 왼쪽 아래 구석: 번호 칸도 흰 상자도 지나가지 않는 곳
                (
                    u[u.len() - frame.strides().1 as usize],
                    v[v.len() - frame.strides().2 as usize],
                )
            })
            .collect();
        assert_eq!(colors[0], (168, 128));
        assert_eq!(colors[45], (156, 156));
        assert_eq!(colors[90].1, 168);
        assert_eq!(colors[180].0, 88);
        assert_eq!(colors[270].1, 88);
    }

    #[test]
    fn white_box_moves_right_and_comes_back() {
        // 512x256에서 상자는 36칸이고, 한 장에 16칸씩 0~476 사이를 오간다
        let mut p = TestPattern::new(512, 256);
        let (side, y0) = (36, 110);
        for (frame, x0) in (0..60).map(|n| (n, n * 16)) {
            let image = p.next_frame();
            if frame < 2 {
                continue; // 처음 두 장은 바탕색도 회색에 가깝다
            }
            let x0 = if x0 < 476 { x0 } else { 952 - x0 };
            let (sy, su, sv) = image.strides();
            let (y, u, v) = image.data();
            let luma = |x: usize, row: usize| y[row * sy as usize + x];
            let color = |x: usize, row: usize| (u[row * su as usize + x], v[row * sv as usize + x]);
            let gray = |x: usize, row: usize| color(x, row) == (128, 128);
            let colored = |x: usize, row: usize| {
                let (u, v) = color(x, row);
                u != 128 && v != 128
            };
            for (x, row) in [(x0, y0), (x0 + side - 1, y0 + side - 1)] {
                assert_eq!(luma(x, row), 235, "{frame}번 장 {x},{row}");
                assert!(gray(x / 2, row / 2), "{frame}번 장 {x},{row}");
            }
            assert!(colored(x0 / 2, y0 / 2 - 1), "{frame}번 장 위쪽");
            assert!(colored(x0 / 2, (y0 + side) / 2), "{frame}번 장 아래쪽");
            assert!(colored((x0 + side) / 2, y0 / 2), "{frame}번 장 오른쪽");
            if x0 > 0 {
                assert!(colored(x0 / 2 - 1, y0 / 2), "{frame}번 장 왼쪽");
            }
            // 번호 칸 16개(24칸씩)도 색이 없어야 압축을 거쳐도 읽힌다
            assert!((0..192).all(|x| gray(x, 0) && gray(x, 11)), "{frame}번 장");
            assert!(colored(192, 0) && colored(0, 12), "{frame}번 장");
        }
    }

    #[test]
    fn counter_reads_without_changing_colors() {
        let mut p = TestPattern::new(640, 360);
        for n in [0u64, 0x1234, 0xa5a5, 0xffff] {
            p.frame = n;
            assert_eq!(
                TestPattern::read_counter_i420(&p.next_frame()),
                Some(n as u16),
                "{n:#x}"
            );
        }
        // 줄 간격이 너비보다 넓어도 둘째 줄부터 밀리지 않는다
        let mut wide = I420Buffer::with_strides(384, 24, 400, 200, 200);
        let y = wide.data_mut().0;
        y.fill(16);
        for (color, read) in [
            (67, Some(0)),
            (68, None),
            (187, None),
            (188, Some(4)),
            (255, Some(4)),
        ] {
            wide.data_mut().0[12 * 400 + 2 * 24 + 12] = color;
            assert_eq!(TestPattern::read_counter_i420(&wide), read, "{color}");
        }
        assert_eq!(
            TestPattern::read_counter_i420(&I420Buffer::new_black(382, 24)),
            None
        );
        assert_eq!(
            TestPattern::read_counter_i420(&I420Buffer::new_black(384, 22)),
            None
        );
    }

    #[test]
    fn i420_frames_are_passed_on_without_copying() {
        let frame = TestPattern::new(64, 64).next_frame();
        let at = frame.data().0.as_ptr();
        assert_eq!(YuvFrame::new(Box::new(frame)).i420().data().0.as_ptr(), at);
    }

    #[test]
    fn other_formats_become_i420() {
        let mut nv12 = libwebrtc::video_frame::NV12Buffer::new(4, 2);
        let (y, uv) = nv12.data_mut();
        y.fill(82);
        uv.chunks_exact_mut(2)
            .for_each(|p| p.copy_from_slice(&[90, 240]));
        let frame = YuvFrame::new(Box::new(nv12));
        let (y, u, v) = frame.i420().data();
        assert_eq!((frame.i420().width(), frame.i420().height()), (4, 2));
        assert_eq!((y[0], u[0], v[0]), (82, 90, 240));
    }

    #[test]
    fn color_chart_has_every_color_and_marked_padding() {
        let chart = color_chart(333, 187, 13);
        assert_eq!(chart.strides(), (346, 180, 180));
        let (y, u, v) = chart.data();
        let mut colors = std::collections::HashSet::new();
        for row in 0..94 {
            for x in 0..167 {
                colors.insert((u[row * 180 + x], v[row * 180 + x]));
            }
            assert!(u[row * 180 + 167..][..13].iter().all(|p| *p == 255));
            assert!(v[row * 180 + 167..][..13].iter().all(|p| *p == 0));
        }
        assert_eq!(colors.len(), 256);
        assert!(colors.contains(&(0, 0)) && colors.contains(&(255, 255)));
        let row: std::collections::HashSet<u8> = y[..333].iter().copied().collect();
        assert_eq!(row.len(), 32);
        assert!(row.contains(&0) && row.contains(&255));
        assert!(y[333..346].iter().all(|p| *p == 235));
    }

    #[test]
    fn small_patterns_have_fewer_bits() {
        // 64칸 너비에는 번호 칸이 두 개만 들어간다 (넘치면 안 됨)
        let mut p = TestPattern::new(64, 64);
        for _ in 0..4 {
            p.next_frame();
        }
        assert!(std::panic::catch_unwind(|| TestPattern::new(62, 64)).is_err());
        assert!(std::panic::catch_unwind(|| TestPattern::new(64, 62)).is_err());
        assert!(std::panic::catch_unwind(|| TestPattern::new(65, 64)).is_err());
        assert!(std::panic::catch_unwind(|| TestPattern::new(64, 65)).is_err());
    }

    #[test]
    fn a_face_moves_a_little_over_a_still_room() {
        let mut face = FacePattern::new(640, 360, 30, 0);
        let (a, b) = (face.next_frame(), {
            for _ in 0..14 {
                face.next_frame();
            }
            face.next_frame()
        });
        let row = |f: &I420Buffer, y: usize| {
            let stride = f.strides().0 as usize;
            f.data().0[y * stride..y * stride + 640].to_vec()
        };
        let moved = |y: usize| {
            let (a, b) = (row(&a, y), row(&b, y));
            a.iter()
                .zip(&b)
                .filter(|(a, b)| a.abs_diff(**b) > 20)
                .count()
        };
        assert!(moved(180) > 4, "얼굴 가장자리가 움직인다: {}", moved(180));
        assert_eq!(moved(4), 0, "방은 가만히 있다");
        assert_ne!(row(&a, 4), row(&b, 4), "그래도 잡음은 장마다 다르다");
    }

    #[test]
    fn the_same_face_moves_at_the_same_speed_at_any_fps() {
        let at = |fps: u32| {
            let mut face = FacePattern::new(640, 360, fps, 0);
            let mut last = face.next_frame();
            // 0.8초 뒤 (한쪽 끝까지 간 때)
            for _ in 0..fps * 4 / 5 {
                last = face.next_frame();
            }
            // 얼굴이 시작하는 자리
            let stride = last.strides().0 as usize;
            let row = &last.data().0[180 * stride..180 * stride + 640];
            row.iter().position(|l| *l > 150).unwrap() as i64
        };
        assert!((at(30) - at(15)).abs() <= 2, "{} {}", at(30), at(15));
    }

    #[test]
    fn every_person_can_be_told_apart() {
        for person in 0..8 {
            let f = FacePattern::new(320, 180, 30, person).next_frame();
            assert_eq!(FacePattern::person_of(&f), Some(person));
        }
        // 시험 화면의 색은 12초에 한 바퀴 돈다. 어느 때에도 사람으로 보이지 않는다.
        let mut screen = TestPattern::new(64, 64);
        for n in 0..360 {
            let seen = FacePattern::person_of(&screen.next_frame());
            assert_eq!(seen, None, "{n}번째 장");
        }
        assert_eq!(
            FacePattern::person_of(&I420Buffer::new_black(320, 180)),
            None
        );
    }
}
