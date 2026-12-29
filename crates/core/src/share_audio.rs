//! 화면 공유에 함께 보내는 소리 (컴퓨터 소리, 시험 영상이면 시험음).
//!
//! 마이크와 다른 소리 트랙(`jojal-share-audio`)으로 보낸다. 이 트랙의 소스는 에코 제거, 잡음 제거,
//! 자동 음량을 거치지 않으므로 음악이 뭉개지지 않는다. 화면 트랙처럼 연결을 만들 때 미리 붙여 두고,
//! 공유하지 않을 때는 소리를 넣지 않아 데이터가 나가지 않는다.

use std::sync::Arc;
use std::time::Duration;

use libwebrtc::audio_frame::AudioFrame;
use libwebrtc::audio_source::native::NativeAudioSource;
use libwebrtc::audio_source::AudioSourceOptions;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::audio::ToneGenerator;
use crate::call::{AUDIO_CHANNELS, AUDIO_FRAME_SAMPLES, AUDIO_SAMPLE_RATE};
use crate::capture::CaptureTarget;

/// 공유 소리 트랙 이름.
pub(crate) const SHARE_AUDIO_TRACK: &str = "jojal-share-audio";
/// 공유 소리 트랙이 속한 스트림. 받는 쪽은 이 이름으로 마이크 소리와 구별한다
/// (받는 트랙의 이름은 libwebrtc가 새로 지어서 보낸 쪽 이름과 다르다).
pub(crate) const SHARE_AUDIO_STREAM: &str = "jojal-share";
/// 공유 소리의 Opus 비트레이트 상한. 기본(32kbps)은 목소리용이라 음악이 뭉개진다.
pub(crate) const SHARE_AUDIO_MAX_BITRATE: u64 = 128_000;
/// 시험 영상을 공유할 때 컴퓨터 소리 대신 보내는 시험음 높이 (Hz).
pub const SHARE_TEST_TONE_HZ: f32 = 660.0;

/// 공유 소리를 어디서 가져올지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShareAudioFeed {
    /// 컴퓨터 소리 (우리 앱 소리는 뺀다)
    System,
    /// 시험음 (시험 영상, CI)
    TestTone,
}

impl ShareAudioFeed {
    /// 공유 대상에 맞는 소리. 시험 영상이면 실제 소리 장치 없이도 소리 길을 시험할 수 있게 시험음을 쓴다.
    pub(crate) fn for_target(target: &CaptureTarget) -> Self {
        match target {
            CaptureTarget::TestPattern { .. }
            | CaptureTarget::MovingWindow { .. }
            | CaptureTarget::StillWindow { .. } => ShareAudioFeed::TestTone,
            _ => ShareAudioFeed::System,
        }
    }
}

/// 공유 소리를 녹음하지 못했을 때 까닭을 받는 곳.
pub(crate) type OnProblem = Arc<dyn Fn(String) + Send + Sync>;

/// 녹음해서 libwebrtc로 넘기기 전에 쌓아 둘 수 있는 10ms 조각 수 (0.5초). 넘치면 버린다.
const QUEUE_FRAMES: usize = 50;

/// 공유 소리 트랙의 소스. 에코 제거, 잡음 제거, 자동 음량을 모두 끈다 (마이크용 처리를 거치지 않음).
pub(crate) fn new_source() -> NativeAudioSource {
    NativeAudioSource::new(
        AudioSourceOptions {
            echo_cancellation: false,
            noise_suppression: false,
            auto_gain_control: false,
        },
        AUDIO_SAMPLE_RATE,
        AUDIO_CHANNELS,
        100,
    )
}

/// 돌고 있는 공유 소리. 버리면 멈춘다.
pub(crate) struct RunningShareAudio {
    _system: Option<jojal_sysaudio::SystemAudio>,
    task: JoinHandle<()>,
}

impl Drop for RunningShareAudio {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 공유 소리를 `source`에 넣기 시작한다. tokio 런타임 안에서 불러야 한다.
///
/// 시작하지 못하면 까닭을 돌려준다. 녹음하는 도중에 멈추면 `on_problem`으로 알린다.
pub(crate) fn start(
    feed: ShareAudioFeed,
    source: NativeAudioSource,
    on_problem: OnProblem,
) -> Result<RunningShareAudio, String> {
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|_| "통화 엔진 밖에서는 소리를 보낼 수 없어요".to_owned())?;
    match feed {
        ShareAudioFeed::TestTone => {
            let task = runtime.spawn(async move {
                let mut tone = ToneGenerator::new(SHARE_TEST_TONE_HZ, 0.3);
                let mut tick = tokio::time::interval(Duration::from_millis(10));
                loop {
                    tick.tick().await;
                    if push(&source, &tone.next_frame()).await.is_err() {
                        break;
                    }
                }
            });
            Ok(RunningShareAudio {
                _system: None,
                task,
            })
        }
        ShareAudioFeed::System => {
            let (tx, mut rx) = mpsc::channel::<Vec<i16>>(QUEUE_FRAMES);
            let mut chunker = Chunker::default();
            let on_samples = Box::new(move |samples: &[f32]| {
                chunker.push(samples, |frame| {
                    // 넘치면 버린다 (libwebrtc가 잠깐 밀려도 녹음 스레드는 멈추지 않는다)
                    let _ = tx.try_send(frame.to_vec());
                });
            });
            let stopped = on_problem.clone();
            let system =
                jojal_sysaudio::SystemAudio::start(on_samples, Box::new(move |why| stopped(why)))?;
            log::info!("컴퓨터 소리 녹음 시작");
            let task = runtime.spawn(async move {
                while let Some(frame) = rx.recv().await {
                    if push(&source, &frame).await.is_err() {
                        break;
                    }
                }
            });
            Ok(RunningShareAudio {
                _system: Some(system),
                task,
            })
        }
    }
}

async fn push(source: &NativeAudioSource, samples: &[i16]) -> Result<(), ()> {
    let frame = AudioFrame {
        data: samples.into(),
        sample_rate: AUDIO_SAMPLE_RATE,
        num_channels: AUDIO_CHANNELS,
        samples_per_channel: samples.len() as u32,
    };
    source.capture_frame(&frame).await.map_err(|e| {
        log::debug!("공유 소리 넣기 실패: {e:?}");
    })
}

/// 아무 길이의 48kHz 모노 f32 샘플을 libwebrtc가 받는 10ms(480개) i16 조각으로 자른다.
#[derive(Debug, Default)]
pub(crate) struct Chunker {
    pending: Vec<i16>,
}

impl Chunker {
    /// 샘플을 넣고, 10ms가 찰 때마다 `out`을 부른다. 남은 것은 다음 번에 이어 붙인다.
    /// -1.0~1.0 밖의 값은 잘라 낸다.
    pub(crate) fn push(&mut self, samples: &[f32], mut out: impl FnMut(&[i16])) {
        for &x in samples {
            // NaN은 0으로 (clamp는 NaN을 그대로 두고, `as i16`이 0으로 바꾼다)
            let x = x.clamp(-1.0, 1.0);
            self.pending.push((x * i16::MAX as f32) as i16);
            if self.pending.len() == AUDIO_FRAME_SAMPLES {
                out(&self.pending);
                self.pending.clear();
            }
        }
    }

    /// 아직 10ms가 안 되어 기다리는 샘플 수.
    #[cfg(test)]
    pub(crate) fn pending(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_are_cut_into_ten_ms_frames() {
        let mut c = Chunker::default();
        let mut frames: Vec<Vec<i16>> = Vec::new();
        // 운영체제는 아무 길이로 준다: 300 + 300 + 500 = 1100 → 480 두 개, 140 남음
        for n in [300, 300, 500] {
            c.push(&vec![0.5; n], |f| frames.push(f.to_vec()));
        }
        assert_eq!(frames.len(), 2);
        assert!(frames.iter().all(|f| f.len() == AUDIO_FRAME_SAMPLES));
        assert_eq!(c.pending(), 140);
        assert_eq!(frames[0][0], (0.5 * i16::MAX as f32) as i16);
        // 큰 덩어리는 한 번에 여러 조각: 140 + 1300 = 1440 → 480 세 개
        c.push(&vec![0.0; 1300], |f| frames.push(f.to_vec()));
        assert_eq!(frames.len(), 5);
        assert_eq!(c.pending(), 0);
        assert_eq!(
            frames[2][139], frames[0][0],
            "앞에 남았던 샘플이 먼저 나간다"
        );
        assert_eq!(frames[2][140], 0);
    }

    #[test]
    fn loud_samples_are_clipped() {
        let mut c = Chunker::default();
        let mut frame = Vec::new();
        let mut samples = vec![0.0; AUDIO_FRAME_SAMPLES];
        samples[0] = 3.0;
        samples[1] = -3.0;
        samples[2] = -1.0;
        samples[3] = f32::NAN;
        c.push(&samples, |f| frame = f.to_vec());
        assert_eq!(&frame[..4], &[i16::MAX, -i16::MAX, -i16::MAX, 0]);
    }

    #[test]
    fn test_pattern_sends_a_tone_and_real_screens_send_computer_sound() {
        let pattern = CaptureTarget::TestPattern {
            width: 64,
            height: 64,
        };
        assert_eq!(
            ShareAudioFeed::for_target(&pattern),
            ShareAudioFeed::TestTone
        );
        for target in [
            CaptureTarget::Picker,
            CaptureTarget::Screen(None),
            CaptureTarget::Screen(Some(2)),
            CaptureTarget::Window(Some(1)),
        ] {
            assert_eq!(ShareAudioFeed::for_target(&target), ShareAudioFeed::System);
        }
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[tokio::test]
    async fn computer_sound_that_cannot_be_recorded_says_why() {
        let problem: OnProblem = Arc::new(|_| panic!("시작 실패는 돌려준다"));
        let err = start(ShareAudioFeed::System, new_source(), problem)
            .err()
            .unwrap();
        assert_eq!(err, jojal_sysaudio::UNSUPPORTED_OS);
        // 시험음은 어디서나 된다
        let problem: OnProblem = Arc::new(|_| {});
        assert!(start(ShareAudioFeed::TestTone, new_source(), problem).is_ok());
    }

    #[test]
    fn the_tone_is_not_a_voice_test_tone() {
        // 시험에서 마이크 시험음(440, 523, 700 등)과 헷갈리지 않게
        assert_eq!(SHARE_TEST_TONE_HZ, 660.0);
        assert_eq!(SHARE_AUDIO_MAX_BITRATE, 128_000);
        assert_ne!(SHARE_AUDIO_STREAM, "jojal");
    }
}
