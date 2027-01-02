//! 컴퓨터 소리(시스템 오디오) 녹음.
//!
//! 화면 공유에 유튜브, 게임, 영상 소리를 함께 보내려고 쓴다. 우리 앱이 내는 소리(상대 목소리,
//! 상대가 공유한 소리)는 녹음에서 뺀다. 그래야 상대 목소리가 메아리로 되돌아가지 않는다.
//!
//! - Windows: WASAPI 프로세스 루프백, "이 프로세스 묶음을 뺀 모든 소리" (Windows 10 2004 이후)
//! - Mac: ScreenCaptureKit 소리 녹음, `excludesCurrentProcessAudio` (macOS 13 이상, 화면 기록 권한)
//! - 그 밖의 운영체제: 지원하지 않음
//!
//! Mac의 ScreenCaptureKit을 다루는 곳이라, 화면을 찍는 픽셀 수를 정하는 일(`mac_pixels`)도 여기 있다.
//!
//! 녹음한 소리는 48kHz 모노 f32(-1.0~1.0)로 바꿔 아무 길이로 넘긴다.

#![deny(unsafe_code)]

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac_pixels;
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;

#[cfg(target_os = "macos")]
pub use mac_pixels::capture_real_pixels;

/// 넘기는 소리의 샘플 수 (1초에).
pub const SAMPLE_RATE: u32 = 48_000;

/// 녹음한 소리를 받는 곳 (48kHz 모노). 운영체제가 정한 길이로 불린다.
pub type OnSamples = Box<dyn FnMut(&[f32]) + Send + 'static>;
/// 녹음하는 도중에 멈췄을 때 (장치가 사라짐 등) 까닭을 받는 곳. 한 번만 불린다.
pub type OnStopped = Box<dyn FnOnce(String) + Send + 'static>;

/// 돌고 있는 컴퓨터 소리 녹음. 버리면 멈춘다.
pub struct SystemAudio {
    #[cfg(target_os = "macos")]
    _inner: mac::Capture,
    #[cfg(windows)]
    _inner: windows::Capture,
}

impl std::fmt::Debug for SystemAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SystemAudio")
    }
}

impl SystemAudio {
    /// 녹음을 시작한다. 시작하지 못하면 사람이 읽을 까닭을 돌려준다.
    ///
    /// 시작에 몇십 ms가 걸릴 수 있어 UI 스레드가 아닌 곳에서 부르는 것이 좋다.
    #[allow(unused_variables)]
    pub fn start(on_samples: OnSamples, on_stopped: OnStopped) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        {
            mac::Capture::start(on_samples, on_stopped).map(|c| Self { _inner: c })
        }
        #[cfg(windows)]
        {
            windows::Capture::start(on_samples, on_stopped).map(|c| Self { _inner: c })
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            Err(UNSUPPORTED_OS.to_owned())
        }
    }
}

/// Mac, Windows가 아닐 때의 까닭.
pub const UNSUPPORTED_OS: &str = "이 운영체제에서는 컴퓨터 소리를 녹음할 수 없어요";

/// 채널이 섞인(interleaved) 샘플을 모노로 섞어 `out`에 붙인다. 채널들의 평균을 쓴다.
pub fn downmix_interleaved(data: &[f32], channels: usize, out: &mut Vec<f32>) {
    if channels == 0 {
        return;
    }
    let scale = 1.0 / channels as f32;
    out.extend(
        data.chunks_exact(channels)
            .map(|frame| frame.iter().sum::<f32>() * scale),
    );
}

/// 채널마다 따로 담긴(planar) 샘플을 모노로 섞어 `out`에 붙인다. 가장 짧은 채널 길이만큼 쓴다.
pub fn downmix_planar(channels: &[&[f32]], out: &mut Vec<f32>) {
    let Some(len) = channels.iter().map(|c| c.len()).min() else {
        return;
    };
    let scale = 1.0 / channels.len() as f32;
    out.extend((0..len).map(|i| channels.iter().map(|c| c[i]).sum::<f32>() * scale));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_is_averaged_to_mono() {
        let mut out = vec![9.0];
        downmix_interleaved(&[1.0, 0.0, -0.5, -0.5, 0.25, 0.75], 2, &mut out);
        assert_eq!(
            out,
            [9.0, 0.5, -0.5, 0.5],
            "앞에 있던 것은 두고 뒤에 붙인다"
        );
    }

    #[test]
    fn mono_and_odd_channel_counts() {
        let mut out = Vec::new();
        downmix_interleaved(&[0.1, 0.2], 1, &mut out);
        assert_eq!(out, [0.1, 0.2]);
        out.clear();
        // 6채널(5.1) 한 장
        downmix_interleaved(&[1.5, 1.5, 0.0, 0.0, 0.0, 0.0], 6, &mut out);
        assert_eq!(out, [0.5]);
        out.clear();
        // 끝에 남는 반쪽 프레임은 버린다
        downmix_interleaved(&[1.0, 1.0, 1.0], 2, &mut out);
        assert_eq!(out, [1.0]);
        out.clear();
        downmix_interleaved(&[1.0, 1.0], 0, &mut out);
        assert!(out.is_empty(), "채널 0은 아무것도 없다");
    }

    #[test]
    fn planar_channels_are_averaged() {
        let mut out = Vec::new();
        downmix_planar(&[&[1.0, 0.5, 0.0], &[0.0, 0.5]], &mut out);
        assert_eq!(out, [0.5, 0.5]);
        out.clear();
        downmix_planar(&[&[0.3]], &mut out);
        assert_eq!(out, [0.3]);
        out.clear();
        downmix_planar(&[], &mut out);
        assert!(out.is_empty());
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn other_systems_say_why_they_cannot_record() {
        let err = SystemAudio::start(Box::new(|_| {}), Box::new(|_| {})).unwrap_err();
        assert_eq!(err, UNSUPPORTED_OS);
    }
}
