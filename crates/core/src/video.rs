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
pub use libwebrtc::video_frame::{BoxVideoFrame, I420Buffer, VideoBuffer};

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

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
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
        let cell = COUNTER_CELL as usize;
        let (w, h) = (width as usize, height as usize);
        if w < cell * COUNTER_BITS as usize || h < cell {
            return None;
        }
        let mut value = 0u16;
        for bit in 0..COUNTER_BITS as usize {
            let (x, y) = (bit * cell + cell / 2, cell / 2);
            let i = (y * w + x) * RGBA_BYTES;
            let lum = (rgba[i] as u32 + rgba[i + 1] as u32 + rgba[i + 2] as u32) / 3;
            match lum {
                0..=60 => {}
                200..=255 => value |= 1 << bit,
                _ => return None,
            }
        }
        Some(value)
    }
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
}
