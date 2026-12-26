//! 소리 관련 작은 도우미.
//!
//! 마이크 없이 통화를 시험할 때 쓰는 시험음 만들기와, 받은 소리의 주파수 재기.

use crate::call::{AUDIO_FRAME_SAMPLES, AUDIO_SAMPLE_RATE};

/// 일정한 높이의 소리(사인파)를 10ms 프레임 단위로 만든다.
#[derive(Debug, Clone)]
pub struct ToneGenerator {
    hz: f32,
    volume: f32,
    phase: f32,
}

impl ToneGenerator {
    /// `hz` 높이, `volume`(0.0~1.0) 크기의 시험음.
    pub fn new(hz: f32, volume: f32) -> Self {
        Self {
            hz,
            volume: volume.clamp(0.0, 1.0),
            phase: 0.0,
        }
    }

    /// 다음 10ms(480 샘플, 48kHz 모노).
    pub fn next_frame(&mut self) -> Vec<i16> {
        let step = 2.0 * std::f32::consts::PI * self.hz / AUDIO_SAMPLE_RATE as f32;
        let mut out = Vec::with_capacity(AUDIO_FRAME_SAMPLES);
        for _ in 0..AUDIO_FRAME_SAMPLES {
            out.push((self.phase.sin() * self.volume * i16::MAX as f32) as i16);
            self.phase += step;
            if self.phase > 2.0 * std::f32::consts::PI {
                self.phase -= 2.0 * std::f32::consts::PI;
            }
        }
        out
    }
}

/// 샘플이 0을 지나는 횟수로 대략의 주파수(Hz)를 잰다.
pub fn estimate_hz(samples: &[i16]) -> f32 {
    if samples.len() < 2 {
        return 0.0;
    }
    let crossings = samples
        .windows(2)
        .filter(|w| (w[0] < 0) != (w[1] < 0))
        .count();
    crossings as f32 / 2.0 / (samples.len() as f32 / AUDIO_SAMPLE_RATE as f32)
}

/// 프레임에서 가장 큰 소리의 크기.
pub fn peak(samples: &[i16]) -> u16 {
    samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_frequency_round_trip() {
        let mut tone = ToneGenerator::new(440.0, 0.3);
        let samples: Vec<i16> = (0..100).flat_map(|_| tone.next_frame()).collect();
        let hz = estimate_hz(&samples);
        assert!((hz - 440.0).abs() < 5.0, "{hz}");
        assert!(peak(&samples) > 9000);
    }
}
