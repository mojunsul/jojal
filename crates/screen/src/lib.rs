//! 화면 찍기에서 운영체제마다 다른 부분. 지금은 Mac에만 있다.
//!
//! - [`capture_real_pixels`]: 창을 Retina 픽셀 그대로 찍게 한다 (이슈 #228).
//! - [`GpuShrink`]: 찍은 화면을 GPU로 줄인다 (이슈 #234). 섞는 비율은 부르는 쪽(`jojal-core`의 `shrink.rs`)이 준다.

#![deny(unsafe_code)]

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac_gpu;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac_pixels;

#[cfg(target_os = "macos")]
pub use mac_gpu::GpuShrink;
#[cfg(target_os = "macos")]
pub use mac_pixels::capture_real_pixels;

/// 줄인 뒤의 칸마다 섞을 원본 칸들.
pub struct Mix {
    /// 칸마다 섞기 시작하는 자리
    pub firsts: Vec<u32>,
    /// 칸마다 섞는 원본 칸 수
    pub count: u32,
    /// 칸마다 `count`개씩. 더하면 1이다.
    pub shares: Vec<f32>,
}
