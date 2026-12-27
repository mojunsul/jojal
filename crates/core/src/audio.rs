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

/// 0.5초 삐, 0.5초 쉼을 되풀이하는 시험음. 계속 울리는 소리보다 덜 거슬리고,
/// 끊겼다 이어지므로 소리가 실제로 오가는지 알아보기 쉽다.
#[derive(Debug, Clone)]
pub struct Beeper {
    tone: ToneGenerator,
    frame: u32,
}

impl Beeper {
    /// 한 번 울리는 길이와 쉬는 길이 (10ms 프레임 수).
    pub const ON_FRAMES: u32 = 50;
    pub const OFF_FRAMES: u32 = 50;

    pub fn new(hz: f32) -> Self {
        Self {
            tone: ToneGenerator::new(hz, 0.2),
            frame: 0,
        }
    }

    /// 다음 10ms(480 샘플, 48kHz 모노). 쉬는 동안은 무음.
    pub fn next_frame(&mut self) -> Vec<i16> {
        let on = self.frame < Self::ON_FRAMES;
        self.frame = (self.frame + 1) % (Self::ON_FRAMES + Self::OFF_FRAMES);
        if on {
            self.tone.next_frame()
        } else {
            vec![0; AUDIO_FRAME_SAMPLES]
        }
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
    fn beeper_alternates_sound_and_silence() {
        let mut beeper = Beeper::new(440.0);
        for round in 0..2 {
            for _ in 0..Beeper::ON_FRAMES {
                assert!(peak(&beeper.next_frame()) > 1000, "{round}번째 삐가 조용함");
            }
            for _ in 0..Beeper::OFF_FRAMES {
                assert_eq!(peak(&beeper.next_frame()), 0, "{round}번째 쉼에 소리가 남");
            }
        }
    }

    #[test]
    fn tone_frequency_round_trip() {
        let mut tone = ToneGenerator::new(440.0, 0.3);
        let samples: Vec<i16> = (0..100).flat_map(|_| tone.next_frame()).collect();
        let hz = estimate_hz(&samples);
        assert!((hz - 440.0).abs() < 5.0, "{hz}");
        assert!(peak(&samples) > 9000);
    }

    #[test]
    fn tone_has_the_asked_volume_and_no_clicks() {
        // 두 프레임으로 나눠 만들어도 이어지는 소리여야 한다: 샘플 사이가 크게 튀지 않음
        let mut tone = ToneGenerator::new(700.0, 0.5);
        let samples: Vec<i16> = (0..50).flat_map(|_| tone.next_frame()).collect();
        assert_eq!(samples.len(), 50 * AUDIO_FRAME_SAMPLES);
        assert!(
            (16_000..=16_384).contains(&peak(&samples)),
            "{}",
            peak(&samples)
        );
        let largest_step = samples
            .windows(2)
            .map(|w| (w[1] as i32 - w[0] as i32).abs())
            .max()
            .unwrap();
        // 사인파의 가장 가파른 곳: 크기 × 2π × 700 / 48000
        assert!(largest_step < 1600, "{largest_step}");
        assert_eq!(samples[0], 0);
        // 오래 울려도 각도가 커지지 않아야 소리가 거칠어지지 않는다
        assert!((0.0..=6.3).contains(&tone.phase), "{}", tone.phase);
        assert!(samples[10] > 0, "올라가는 쪽으로 시작");
    }

    #[test]
    fn volume_is_limited() {
        assert_eq!(peak(&ToneGenerator::new(1000.0, 9.0).next_frame()), 32767);
        assert_eq!(peak(&ToneGenerator::new(1000.0, -1.0).next_frame()), 0);
    }

    #[test]
    fn measuring_short_or_silent_sound() {
        assert_eq!(estimate_hz(&[]), 0.0);
        assert_eq!(estimate_hz(&[5]), 0.0);
        assert_eq!(estimate_hz(&[0; 480]), 0.0);
        // 샘플 두 개에서 한 번 지나감: 반 바퀴 / (2/48000초)
        assert_eq!(estimate_hz(&[-1, 1]), 12_000.0);
        assert_eq!(peak(&[]), 0);
        assert_eq!(peak(&[3, i16::MIN]), 32768);
    }
}
