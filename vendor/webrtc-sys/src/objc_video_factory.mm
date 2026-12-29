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
#import <VideoToolbox/VideoToolbox.h>
#import <sdk/objc/base/RTCVideoCodecInfo.h>

#include <dlfcn.h>

namespace {
bool Broken(const char* how) { const char* b = getenv("JOJAL_BREAK"); return b && strstr(b, how); }

// Smaller sessions keep the default rate control; libwebrtc itself only counts
// on hardware encoding above 360p.
constexpr int32_t kLowLatencyMinPixels = 640 * 360;

using CreateSession = decltype(&VTCompressionSessionCreate);

CreateSession SystemCreateSession() {
  static CreateSession create = [] {
    void* videotoolbox = dlopen(
        "/System/Library/Frameworks/VideoToolbox.framework/VideoToolbox",
        RTLD_LAZY | RTLD_LOCAL);
    return reinterpret_cast<CreateSession>(
        dlsym(videotoolbox, "VTCompressionSessionCreate"));
  }();
  return create;
}

}  // namespace

// The prebuilt libwebrtc has no switch for VideoToolbox's low-latency rate
// control. The linker prefers this definition to the one in the framework, so
// libwebrtc's H.264 encoder opens its session here.
extern "C" OSStatus VTCompressionSessionCreate(
    CFAllocatorRef allocator,
    int32_t width,
    int32_t height,
    CMVideoCodecType codec,
    CFDictionaryRef specification,
    CFDictionaryRef source_attributes,
    CFAllocatorRef data_allocator,
    VTCompressionOutputCallback callback,
    void* refcon,
    VTCompressionSessionRef* session) {
  CreateSession create = SystemCreateSession();
  if (!create) {
    return kVTCouldNotFindVideoEncoderErr;
  }
  if (!Broken("nolow") && codec == kCMVideoCodecType_H264 &&
      width * height >= kLowLatencyMinPixels) {
    NSMutableDictionary* low_latency = [NSMutableDictionary
        dictionaryWithDictionary:(__bridge NSDictionary*)specification];
    low_latency[(__bridge NSString*)
                    kVTVideoEncoderSpecification_EnableLowLatencyRateControl] =
        @YES;
    OSStatus status =
        create(allocator, width, height, codec,
               (__bridge CFDictionaryRef)low_latency, source_attributes,
               data_allocator, callback, refcon, session);
    fprintf(stderr, "LOWLAT %dx%d %d\n", width, height, (int)status);
    if (status == noErr) {
      return status;
    }
  }
  return create(allocator, width, height, codec, specification,
                source_attributes, data_allocator, callback, refcon, session);
}

// Encodes H.264 as High profile, level 5.2, whatever was negotiated.
//
// Peers without a hardware encoder only offer Constrained Baseline 3.1. That
// costs quality, and makes libwebrtc tell VideoToolbox to expect 15 fps at
// 1080p. Every decoder we ship (FFmpeg, VideoToolbox) follows the SPS in the
// stream instead of the SDP.
@interface JojalVideoEncoderFactory : RTC_OBJC_TYPE (RTCDefaultVideoEncoderFactory)
@end

@implementation JojalVideoEncoderFactory

- (id<RTC_OBJC_TYPE(RTCVideoEncoder)>)createEncoder:
    (RTC_OBJC_TYPE(RTCVideoCodecInfo) *)info {
  if (!Broken("noprofile") && [info.name isEqualToString:@"H264"]) {
    NSMutableDictionary* parameters =
        [NSMutableDictionary dictionaryWithDictionary:info.parameters];
    parameters[@"profile-level-id"] = @"640c34";
    info = [[RTC_OBJC_TYPE(RTCVideoCodecInfo) alloc] initWithName:info.name
                                                       parameters:parameters];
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
