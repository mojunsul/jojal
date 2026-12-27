// Jojal 패치: 받는 쪽에서 복호화 전에 인코딩된 프레임(암호문)을 복사해 꺼낸다.
// 화면 공유 포워더가 받은 화면을 풀지 않고 다른 시청자에게 그대로 넘기는 데 쓴다.
#pragma once

#include <stdint.h>

#include <map>
#include <memory>

#include "api/frame_transformer_interface.h"
#include "api/scoped_refptr.h"
#include "livekit/frame_cryptor.h"
#include "livekit/rtp_sender.h"
#include "rtc_base/synchronization/mutex.h"
#include "rust/cxx.h"

namespace livekit_ffi {

class EncodedTapObserverWrapper;

/// 복호화 앞에 끼워 넣는 변환기. 프레임 바이트를 Rust로 복사해 넘기고, 프레임은 그대로 다음(복호화)으로 보낸다.
class EncodedTapTransformer : public webrtc::FrameTransformerInterface {
 public:
  explicit EncodedTapTransformer(rust::Box<EncodedTapObserverWrapper> observer);
  ~EncodedTapTransformer() override;

  void Transform(
      std::unique_ptr<webrtc::TransformableFrameInterface> frame) override;
  void RegisterTransformedFrameCallback(
      webrtc::scoped_refptr<webrtc::TransformedFrameCallback> callback) override;
  void RegisterTransformedFrameSinkCallback(
      webrtc::scoped_refptr<webrtc::TransformedFrameCallback> callback,
      uint32_t ssrc) override;
  void UnregisterTransformedFrameCallback() override;
  void UnregisterTransformedFrameSinkCallback(uint32_t ssrc) override;

 private:
  rust::Box<EncodedTapObserverWrapper> observer_;
  webrtc::Mutex mutex_;
  webrtc::scoped_refptr<webrtc::TransformedFrameCallback> callback_;
  std::map<uint32_t, webrtc::scoped_refptr<webrtc::TransformedFrameCallback>>
      sink_callbacks_;
};

class EncodedTap {
 public:
  explicit EncodedTap(rust::Box<EncodedTapObserverWrapper> observer);
  webrtc::scoped_refptr<webrtc::FrameTransformerInterface> transformer() const {
    return transformer_;
  }

 private:
  webrtc::scoped_refptr<EncodedTapTransformer> transformer_;
};

std::shared_ptr<EncodedTap> new_encoded_tap(
    rust::Box<EncodedTapObserverWrapper> observer);

/// 받는 쪽 FrameCryptor 앞에 끼운다. 보내는 쪽 FrameCryptor면 false.
bool attach_encoded_tap(const FrameCryptor& cryptor,
                        std::shared_ptr<EncodedTap> tap);

/// 보내는 쪽에 키프레임을 바로 만들라고 한다 (포워더가 시청자 대신 요청).
bool generate_key_frame(const RtpSender& sender);

}  // namespace livekit_ffi
