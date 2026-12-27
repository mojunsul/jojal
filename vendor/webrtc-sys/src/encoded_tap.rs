//! Jojal 패치: 받는 쪽에서 복호화 전 인코딩된 영상 프레임(암호문)을 꺼낸다.

use crate::impl_thread_safety;

#[cxx::bridge(namespace = "livekit_ffi")]
pub mod ffi {
    #[repr(i32)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TappedCodec {
        Unknown,
        VP8,
        VP9,
        H264,
        H265,
        AV1,
    }

    #[derive(Debug, Clone, Copy)]
    pub struct TappedFrame {
        pub codec: TappedCodec,
        pub keyframe: bool,
        pub width: u32,
        pub height: u32,
        pub rtp_timestamp: u32,
    }

    unsafe extern "C++" {
        include!("livekit/encoded_tap.h");

        type FrameCryptor = crate::frame_cryptor::ffi::FrameCryptor;
        type RtpSender = crate::rtp_sender::ffi::RtpSender;

        pub type EncodedTap;

        pub fn new_encoded_tap(observer: Box<EncodedTapObserverWrapper>) -> SharedPtr<EncodedTap>;
        pub fn attach_encoded_tap(cryptor: &FrameCryptor, tap: SharedPtr<EncodedTap>) -> bool;
        pub fn generate_key_frame(sender: &RtpSender) -> bool;
    }

    extern "Rust" {
        type EncodedTapObserverWrapper;
        fn on_frame(self: &EncodedTapObserverWrapper, info: TappedFrame, data: &[u8]);
    }
}

impl_thread_safety!(ffi::EncodedTap, Send + Sync);

pub type OnTappedFrame = Box<dyn Fn(ffi::TappedFrame, &[u8]) + Send + Sync + 'static>;

pub struct EncodedTapObserverWrapper {
    callback: OnTappedFrame,
}

impl EncodedTapObserverWrapper {
    pub fn new(callback: OnTappedFrame) -> Self {
        Self { callback }
    }

    fn on_frame(&self, info: ffi::TappedFrame, data: &[u8]) {
        (self.callback)(info, data);
    }
}
