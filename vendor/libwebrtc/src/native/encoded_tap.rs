//! Jojal 패치: 받는 쪽에서 복호화 전 인코딩된 영상 프레임(종단 간 암호문)을 꺼낸다.
//!
//! 화면 공유 포워더가 받은 화면을 풀어 다시 인코딩하지 않고, 공유한 사람의 키로 암호화된 그대로
//! 다른 시청자에게 넘기는 데 쓴다. 꺼낸 뒤에도 프레임은 원래대로 복호화와 디코딩으로 간다.

use cxx::SharedPtr;
use webrtc_sys::encoded_tap as sys_tap;

use super::frame_cryptor::FrameCryptor;
use crate::rtp_sender::RtpSender;
use crate::video_frame::EncodedVideoCodec;

/// 꺼낸 프레임의 정보.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TappedFrameInfo {
    /// 코덱 (모르는 코덱이면 `None`)
    pub codec: Option<EncodedVideoCodec>,
    pub keyframe: bool,
    pub width: u32,
    pub height: u32,
    pub rtp_timestamp: u32,
}

/// 복호화 앞에 끼우는 탭.
#[derive(Clone)]
pub struct EncodedTap {
    sys_handle: SharedPtr<sys_tap::ffi::EncodedTap>,
}

impl EncodedTap {
    /// `on_frame`은 libwebrtc 스레드에서 불린다. 바이트는 복사해 가야 한다.
    pub fn new(on_frame: impl Fn(TappedFrameInfo, &[u8]) + Send + Sync + 'static) -> Self {
        let wrapper = sys_tap::EncodedTapObserverWrapper::new(Box::new(move |info, data| {
            on_frame(
                TappedFrameInfo {
                    codec: match info.codec {
                        sys_tap::ffi::TappedCodec::VP8 => Some(EncodedVideoCodec::VP8),
                        sys_tap::ffi::TappedCodec::VP9 => Some(EncodedVideoCodec::VP9),
                        sys_tap::ffi::TappedCodec::H264 => Some(EncodedVideoCodec::H264),
                        sys_tap::ffi::TappedCodec::H265 => Some(EncodedVideoCodec::H265),
                        sys_tap::ffi::TappedCodec::AV1 => Some(EncodedVideoCodec::AV1),
                        _ => None,
                    },
                    keyframe: info.keyframe,
                    width: info.width,
                    height: info.height,
                    rtp_timestamp: info.rtp_timestamp,
                },
                data,
            )
        }));
        Self { sys_handle: sys_tap::ffi::new_encoded_tap(Box::new(wrapper)) }
    }

    /// 받는 쪽 FrameCryptor 앞에 끼운다. 보내는 쪽 FrameCryptor면 false.
    pub fn attach(&self, receiver_cryptor: &FrameCryptor) -> bool {
        sys_tap::ffi::attach_encoded_tap(&receiver_cryptor.sys_handle, self.sys_handle.clone())
    }
}

/// 보내는 쪽에 키프레임을 바로 만들라고 한다.
pub fn generate_key_frame(sender: &RtpSender) -> bool {
    sys_tap::ffi::generate_key_frame(&sender.handle.sys_handle)
}
