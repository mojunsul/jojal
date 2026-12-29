/*
 * Copyright 2025 LiveKit, Inc.
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

#include "livekit/objc_video_factory.h"

#import <sdk/objc/components/video_codec/RTCDefaultVideoDecoderFactory.h>
#import <sdk/objc/components/video_codec/RTCDefaultVideoEncoderFactory.h>
#import <sdk/objc/components/video_codec/RTCVideoEncoderFactorySimulcast.h>
#include "sdk/objc/native/api/video_decoder_factory.h"
#include "sdk/objc/native/api/video_encoder_factory.h"

#include <TargetConditionals.h>

#if TARGET_OS_OSX
#import <sdk/objc/base/RTCVideoCodecInfo.h>

// Encodes H.264 as Constrained High, level 5.2, whatever was negotiated.
//
// Peers without a hardware encoder only offer Constrained Baseline 3.1, and
// libwebrtc turns on VideoToolbox's low-latency rate control only for the High
// profiles. Without it a still screen stays blurry however much bandwidth is
// left. Every decoder we ship (FFmpeg, VideoToolbox) follows the SPS in the
// stream instead of the SDP.
@interface JojalVideoEncoderFactory : RTC_OBJC_TYPE (RTCDefaultVideoEncoderFactory)
@end

@implementation JojalVideoEncoderFactory

- (id<RTC_OBJC_TYPE(RTCVideoEncoder)>)createEncoder:
    (RTC_OBJC_TYPE(RTCVideoCodecInfo) *)info {
  if ([info.name isEqualToString:@"H264"]) {
    NSMutableDictionary* parameters =
        [NSMutableDictionary dictionaryWithDictionary:info.parameters];
    parameters[@"profile-level-id"] = @"640c34";
    info = [[[RTC_OBJC_TYPE(RTCVideoCodecInfo) alloc]
        initWithName:info.name
          parameters:parameters] autorelease];
  }
  return [super createEncoder:info];
}

@end
#endif  // TARGET_OS_OSX

namespace livekit_ffi {

std::unique_ptr<webrtc::VideoEncoderFactory> CreateObjCVideoEncoderFactory() {
#if TARGET_OS_OSX
  RTC_OBJC_TYPE(RTCDefaultVideoEncoderFactory)* encoderFactory = [[JojalVideoEncoderFactory alloc] init];
#else
  RTC_OBJC_TYPE(RTCDefaultVideoEncoderFactory)* encoderFactory = [[RTC_OBJC_TYPE(RTCDefaultVideoEncoderFactory) alloc] init];
#endif
  RTC_OBJC_TYPE(RTCVideoEncoderFactorySimulcast)* simulcastFactory =
      [[RTC_OBJC_TYPE(RTCVideoEncoderFactorySimulcast) alloc] initWithPrimary:encoderFactory fallback:encoderFactory];
  return webrtc::ObjCToNativeVideoEncoderFactory(simulcastFactory);
}

std::unique_ptr<webrtc::VideoDecoderFactory> CreateObjCVideoDecoderFactory() {
  return webrtc::ObjCToNativeVideoDecoderFactory([[RTC_OBJC_TYPE(RTCDefaultVideoDecoderFactory) alloc] init]);
}

}  // namespace livekit_ffi
