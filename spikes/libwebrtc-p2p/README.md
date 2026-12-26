# 실험: LiveKit 서버 없이 libwebrtc로 P2P 연결

설계 문서의 1단계 첫 확인 항목입니다. LiveKit의 Rust 바인딩(`libwebrtc` 크레이트)을
LiveKit 서버 없이, 우리 시그널링만으로 쓸 수 있는지 봅니다.

## 하는 일

한 프로세스 안에 피어 A와 B를 만들고, 시그널링 서버 자리에 채널을 두어
SDP와 ICE 후보를 **문자열로** 주고받습니다. 실제 시그널링 서버도 문자열만 전달하면 되므로,
여기서 되면 서버 PC의 시그널링 서버로 그대로 옮길 수 있습니다.

1. 두 피어가 `Connected` 상태가 되는지
2. 데이터 채널로 텍스트를 주고받는지 (채팅·제어 메시지용)
3. A가 만든 440Hz 소리가 Opus로 인코딩되어 B에서 디코딩되는지

마이크와 스피커는 쓰지 않습니다(`NativeAudioSource`로 소리를 직접 넣음).
그래서 CI 러너에서도 돌아갑니다.

## 결과 (Linux x64, 4코어)

```
[A] 합의된 오디오 코덱: 111 opus/48000/2
✅ P2P 연결 성공 (14ms)
✅ 데이터 채널 성공
[B] 오디오 프레임 301개 수신, 소리 있는 프레임 300개, 추정 주파수 440Hz
✅ 오디오 전달 성공 (Opus 인코딩/디코딩 경유)
```

| 항목 | 값 |
| --- | --- |
| 처음부터 빌드 (미리 빌드된 libwebrtc 내려받기 포함) | 약 1분 10초 |
| 실행 파일 크기 (release, strip) | 약 21MB |
| `target/` 크기 | 약 1.3GB |
| 미리 빌드된 libwebrtc 압축 파일 | mac-arm64 259MB, mac-x64 218MB, win-x64 109MB, linux-x64 149MB |

## 실행

```sh
cd spikes/libwebrtc-p2p
cargo run --release
```

macOS는 추가 준비가 필요 없습니다.
Windows는 libwebrtc가 C 런타임을 정적으로(/MT) 링크하므로, Rust도 `+crt-static`으로 맞춥니다.
이 설정은 `.cargo/config.toml`에 들어 있어 따로 할 일은 없습니다.
**Linux는 clang 21 이상이 필요합니다.** 미리 빌드된 libwebrtc가 Chromium의 libc++로 만들어져서
Ubuntu 24.04 기본 clang 18로는 빌드가 멈춥니다.

glib 개발 헤더도 필요합니다.

```sh
sudo apt-get install libglib2.0-dev libx11-dev libxext-dev
CC=clang-21 CXX=clang++-21 cargo run --release
```

## 아직 확인하지 않은 것

- 서로 다른 기기, 서로 다른 집 사이 연결 (이 실험은 같은 기기 안의 UDP)
- STUN/TURN(서버 PC의 coturn)을 넣은 연결
- 실제 마이크·스피커와 에코 제거 (`create_device_audio_track`과 플랫폼 오디오 장치 모듈)
