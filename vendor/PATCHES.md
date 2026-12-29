# vendor/ 패치

M5 화면 공유 포워딩에서 포워더가 받은 화면을 **풀지 않고**(공유한 사람의 키로 암호화된 그대로) 다른 시청자에게
넘기려면, 받는 쪽에서 복호화 전에 인코딩된 프레임을 꺼낼 수 있어야 한다. crates.io의 webrtc-sys에는 이 길이
없어서 사본을 두고 조금 고쳤다. libwebrtc 자체(미리 빌드된 바이너리)는 그대로 쓴다.

| 크레이트 | 판 | 고친 곳 |
|---|---|---|
| webrtc-sys | 0.4.2 | `include/livekit/encoded_tap.h`, `src/encoded_tap.cpp`, `src/encoded_tap.rs` (새 파일), `include/livekit/frame_cryptor.h`와 `src/frame_cryptor.cpp`에 `FrameCryptor::set_receive_tap`, `build.rs`와 `src/lib.rs`에 새 파일 등록 |
| webrtc-sys | 0.4.2 | `src/peer_connection.cpp`의 `~PeerConnection`에서 먼저 `Close()` |
| webrtc-sys | 0.4.2 | `src/desktop_capturer.cpp`: Windows에서 캡처기를 처음 만들 때 `CoIncrementMTAUsage` |
| webrtc-sys | 0.4.2 | `src/rtp_parameters.rs`, `src/rtp_parameters.cpp`: 인코딩마다 보낼 코덱(`codec_payload_type`) |
| webrtc-sys | 0.4.2 | `src/objc_video_factory.mm`: Mac의 H.264 인코더를 저지연 방식으로 켜고 High 프로파일로 (`VTCompressionSessionCreate`, `JojalVideoEncoderFactory`) |
| libwebrtc | 0.5.2 | `src/rtp_parameters.rs`, `src/native/rtp_parameters.rs`: 위 값을 `RtpEncodingParameters::codec_payload_type`으로, `RtpCodecParameters::parameters`를 공개 |
| webrtc-sys | 0.4.2 | `include/livekit/audio_track.h`, `src/audio_track.cpp`, `src/audio_track.rs`: `AudioTrack::set_volume` |
| libwebrtc | 0.5.2 | `src/audio_track.rs`, `src/native/audio_track.rs`: 위 함수를 `RtcAudioTrack::set_volume`으로 |
| libwebrtc | 0.5.2 | `src/native/encoded_tap.rs` (새 파일), `src/native/mod.rs`, `src/lib.rs`의 `native` 모듈에 등록 |

## 무엇을 하나

- `EncodedTap`: 받는 쪽 FrameCryptor 앞에 끼우는 변환기. 영상 프레임(코덱, 키프레임 여부, 크기, RTP 시각, 바이트)을
  복사해 Rust로 넘기고, 프레임은 그대로 복호화와 디코딩으로 보낸다. LiveKit에 이미 있는 `ChainedFrameTransformer`로
  복호화 변환기와 잇는다. 그래서 포워더도 화면을 그대로 본다.
- `generate_key_frame(RtpSender)`: 보내는 쪽에 키프레임을 바로 만들라고 한다. 시청자가 키프레임을 원하면 포워더가
  공유한 사람에게 부탁하고, 공유한 사람이 이걸 부른다.

- `~PeerConnection`에서 `Close()`: webrtc-sys의 C++ PeerConnection은 그 자신이 libwebrtc의 옵저버인데, 닫지 않고
  사라지면 libwebrtc에 이미 올라간 상태 변화 작업(예: ICE 끊김)이 사라진 옵저버를 불러 죽을 수 있다. Mac CI의 포워딩
  시험에서 참가자가 나갈 때 실제로 그랬다. 닫힌 연결은 옵저버를 부르지 않으므로 사라지기 전에 닫는다.
- `CoIncrementMTAUsage`: libwebrtc의 WGC 코드는 COM을 켜지 않은 채 WinRT를 쓴다. 다른 스레드(소리 장치 코드)가 켜 둔
  COM에 얹혀 있다가 그 스레드가 COM을 끄면, 쓰던 `GraphicsCapture.dll`이 내려가 프로세스가 죽는다. 앱을 켤 때 창 목록과
  소리 장치 목록을 동시에 읽어서 GitHub의 Windows에서 실제로 그랬다. 그래서 프로세스가 끝날 때까지 COM을 켜 둔다.
  `cargo test -p jojal-core --test source_list`가 지킨다.

- `codec_payload_type`: 협상한 코덱 중 무엇으로 보낼지 보내는 쪽이 정한다 (`webrtc::RtpEncodingParameters::codec`).
  다시 협상하지 않고 통화 중에도 바뀐다. 하드웨어 H.264 인코더가 없는 컴퓨터가 화면을 VP9로 보낼 때와(#199), 포워더가
  받은 코덱 그대로 넘길 때 쓴다. 한 번 정하면 비워도 돌아가지 않으므로 첫 코덱으로 되돌릴 때도 번호로 정한다.

- `set_volume`: 받은 소리 트랙 하나를 이 컴퓨터에서 들려줄 크기 (`webrtc::AudioSourceInterface::SetVolume`, 0~10).
  libwebrtc가 받은 소리를 섞기 전에 곱하므로 다른 트랙은 그대로다. 공유 소리 크기를 바꿀 때 쓴다(#209).
  받은 소리를 꺼내 가는 쪽(`NativeAudioStream`)은 곱하기 전의 소리를 받는다.
- `VTCompressionSessionCreate`: libwebrtc가 여는 VideoToolbox 방식은 화면이 멈춰도 남는 업로드를 쓰지 않아 흐린 채로
  머문다. 저지연 방식(화상 통화용)은 한 장마다 목표에 맞춰 쓰므로 바로 또렷해진다 (#220). libwebrtc는 미리 빌드된
  라이브러리라 고칠 수 없어, 이 함수를 우리 파일에 같은 이름으로 두고 방식만 더한 뒤 시스템 함수를 부른다. 그 방식으로
  못 열면 원래대로 연다. `cargo test -p jojal-core --test screen_share a_still_screen`이 Mac에서 지킨다.

보내는 쪽(인코더 없이 받은 프레임을 그대로 보내기)은 고치지 않았다. libwebrtc 0.5.2에 이미 있다:
`NativeVideoSource::new_encoded`, `VideoEncoderBackend::PreEncoded`.

## 판 올리는 법

1. 새 판을 `~/.cargo/registry/src/*/` 에서 `vendor/`로 복사하고 `.cargo_vcs_info.json`, `Cargo.lock`, `Cargo.toml.orig`를 지운다.
2. 위 표의 파일을 옮기고 고친다 (새 파일 3+1개는 그대로 복사, 나머지는 몇 줄).
3. 루트 `Cargo.toml`의 `[patch.crates-io]`와 `crates/core/Cargo.toml`의 `libwebrtc = "=..."` 판을 맞춘다.
4. `cargo test -p jojal-core codec`으로 보낼 코덱 정하기를, `cargo test -p jojal-core --test encoded_passthrough`로 VP8·H264 전달과 "키 없는 시청자는 0장"을,
   `cargo test -p jojal-core --test screen_share only_the_share`로 공유 소리만 커지고 작아지는 것을 확인한다.

LiveKit에 기능 제안으로 올려 받아들여지면 이 폴더는 지울 수 있다.
