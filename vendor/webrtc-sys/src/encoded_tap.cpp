// Jojal 패치: 복호화 전 프레임 꺼내기. encoded_tap.h 참고.
#include "livekit/encoded_tap.h"

#include <cctype>
#include <string>

#include "webrtc-sys/src/encoded_tap.rs.h"

namespace livekit_ffi {

namespace {

TappedCodec CodecFromMime(const std::string& mime) {
  std::string m;
  m.reserve(mime.size());
  for (char c : mime) {
    m.push_back(static_cast<char>(std::tolower(static_cast<unsigned char>(c))));
  }
  if (m == "video/vp8") return TappedCodec::VP8;
  if (m == "video/vp9") return TappedCodec::VP9;
  if (m == "video/h264") return TappedCodec::H264;
  if (m == "video/h265") return TappedCodec::H265;
  if (m == "video/av1") return TappedCodec::AV1;
  return TappedCodec::Unknown;
}

}  // namespace

EncodedTapTransformer::EncodedTapTransformer(
    rust::Box<EncodedTapObserverWrapper> observer)
    : observer_(std::move(observer)) {}

EncodedTapTransformer::~EncodedTapTransformer() = default;

void EncodedTapTransformer::Transform(
    std::unique_ptr<webrtc::TransformableFrameInterface> frame) {
  if (frame->GetDirection() ==
      webrtc::TransformableFrameInterface::Direction::kReceiver) {
    auto* video =
        static_cast<webrtc::TransformableVideoFrameInterface*>(frame.get());
    // 소리 트랙에도 같은 변환기가 붙을 수 있어 MIME으로 영상만 고른다.
    if (frame->GetMimeType().rfind("video/", 0) == 0) {
      auto meta = video->Metadata();
      TappedFrame info{};
      info.codec = CodecFromMime(frame->GetMimeType());
      info.keyframe = video->IsKeyFrame();
      info.width = meta.GetWidth();
      info.height = meta.GetHeight();
      info.rtp_timestamp = frame->GetTimestamp();
      auto data = frame->GetData();
      observer_->on_frame(info,
                          rust::Slice<const uint8_t>(data.data(), data.size()));
    }
  }
  webrtc::scoped_refptr<webrtc::TransformedFrameCallback> cb;
  {
    webrtc::MutexLock lock(&mutex_);
    auto it = sink_callbacks_.find(frame->GetSsrc());
    cb = it != sink_callbacks_.end() ? it->second : callback_;
  }
  if (cb) {
    cb->OnTransformedFrame(std::move(frame));
  }
}

void EncodedTapTransformer::RegisterTransformedFrameCallback(
    webrtc::scoped_refptr<webrtc::TransformedFrameCallback> callback) {
  webrtc::MutexLock lock(&mutex_);
  callback_ = callback;
}

void EncodedTapTransformer::RegisterTransformedFrameSinkCallback(
    webrtc::scoped_refptr<webrtc::TransformedFrameCallback> callback,
    uint32_t ssrc) {
  webrtc::MutexLock lock(&mutex_);
  sink_callbacks_[ssrc] = callback;
}

void EncodedTapTransformer::UnregisterTransformedFrameCallback() {
  webrtc::MutexLock lock(&mutex_);
  callback_ = nullptr;
}

void EncodedTapTransformer::UnregisterTransformedFrameSinkCallback(
    uint32_t ssrc) {
  webrtc::MutexLock lock(&mutex_);
  sink_callbacks_.erase(ssrc);
}

EncodedTap::EncodedTap(rust::Box<EncodedTapObserverWrapper> observer)
    : transformer_(webrtc::make_ref_counted<EncodedTapTransformer>(
          std::move(observer))) {}

std::shared_ptr<EncodedTap> new_encoded_tap(
    rust::Box<EncodedTapObserverWrapper> observer) {
  return std::make_shared<EncodedTap>(std::move(observer));
}

bool attach_encoded_tap(const FrameCryptor& cryptor,
                        std::shared_ptr<EncodedTap> tap) {
  if (!tap) {
    return false;
  }
  return cryptor.set_receive_tap(tap->transformer());
}

bool generate_key_frame(const RtpSender& sender) {
  return sender.rtc_sender()->GenerateKeyFrame({}).ok();
}

}  // namespace livekit_ffi
