//! Mac 화면을 Retina 픽셀 그대로 찍게 한다 (이슈 #228).
//!
//! libwebrtc는 ScreenCaptureKit에 `SCCaptureResolutionNominal`을 정한다. 그러면 창은 1배 크기로 그려져
//! 가로세로 절반의 픽셀만 온다. libwebrtc는 미리 빌드된 라이브러리라 고칠 수 없어서, 값을 정하는 함수를
//! 바꿔 늘 `Best`로 정하게 한다.

use std::sync::OnceLock;

use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::sel;
use objc2_screen_capture_kit::SCCaptureResolutionType;

type SetResolution = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, SCCaptureResolutionType);

/// 원래 함수
static ORIGINAL: OnceLock<SetResolution> = OnceLock::new();

/// 몇 번 불러도 된다. macOS 13에는 이 설정이 없으므로 아무 일도 하지 않는다.
pub fn capture_real_pixels() {
    let Some(method) = AnyClass::get(c"SCStreamConfiguration")
        .and_then(|class| class.instance_method(sel!(setCaptureResolution:)))
    else {
        return;
    };
    ORIGINAL.get_or_init(|| {
        // SAFETY: `setCaptureResolution:`은 정수 하나를 받고 아무것도 돌려주지 않는다.
        unsafe { std::mem::transmute::<Imp, SetResolution>(method.implementation()) }
    });
    // SAFETY: 받는 값과 돌려주는 값이 원래 함수와 같다.
    unsafe { method.set_implementation(std::mem::transmute::<SetResolution, Imp>(always_best)) };
}

unsafe extern "C-unwind" fn always_best(
    config: *mut AnyObject,
    name: Sel,
    _asked: SCCaptureResolutionType,
) {
    if let Some(original) = ORIGINAL.get() {
        // SAFETY: 받은 그대로 원래 함수에 넘긴다.
        unsafe { original(config, name, SCCaptureResolutionType::Best) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_screen_capture_kit::SCStreamConfiguration;

    #[test]
    fn a_nominal_request_becomes_best() {
        let asked_for_nominal = || {
            // SAFETY: 막 만든 설정 객체를 이 스레드에서만 쓴다.
            unsafe {
                let config = SCStreamConfiguration::new();
                config.setCaptureResolution(SCCaptureResolutionType::Nominal);
                config.captureResolution()
            }
        };
        assert_eq!(asked_for_nominal(), SCCaptureResolutionType::Nominal);
        for _ in 0..2 {
            capture_real_pixels();
            assert_eq!(asked_for_nominal(), SCCaptureResolutionType::Best);
        }
    }
}
