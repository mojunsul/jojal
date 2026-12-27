# Jojal (조잘)

친구끼리 쓰는 가볍고 빠른 P2P 음성 통화·화면 공유 앱입니다.
통화 내용은 기기끼리 직접 오가고, 상시 서버비 없이 동작하는 것을 목표로 합니다.

## 목표

- **가볍고 빠르게:** 네트워크(통화, 화면 공유)와 화면 그리기 모두
- **플랫폼:** 1차 macOS, Windows · 2차 Android, iOS
- **인원:** 보통 5명 이하, 최대 8명
- **비용:** 상시 서버비 0원. 꼭 필요한 연결 도우미(시그널링, TURN)는 집 서버 PC에서
- **보안:** 모든 통화는 종단 간 암호화, 친구로 등록한 사람만 연결

## 기술 스택

| 층 | 선택 |
| --- | --- |
| 코어 | Rust |
| 미디어 엔진 | libwebrtc (LiveKit의 Rust 바인딩). 안 맞으면 str0m |
| NAT 통과 | WebRTC ICE + 서버 PC의 coturn (STUN/TURN) |
| 시그널링·신원 | 서버 PC의 작은 Rust 웹소켓 서버 + 기기별 ed25519 키 서명 |
| 채팅·제어 메시지 | WebRTC 데이터 채널 |
| UI | Slint (2단계에서 검증) |

## 저장소 구조

```
crates/
  protocol/    jojal-protocol: 신원 키(ed25519)와 시그널링 메시지 형식. 서버와 클라이언트가 함께 씀
  core/        jojal-core: 통화 엔진(libwebrtc), 시그널링 클라이언트, 신원·친구 목록 저장
  cli/         jojal-cli: 터미널에서 1:1 음성 통화와 화면 공유, 캡처·화면 공유 측정 (실행 파일 이름 `jojal`)
  app/         jojal-app: Slint 데스크톱 앱. 통화 화면, 화면 공유, 1080p 영상 표시 측정
  signaling/   jojal-signaling: 서버 PC에서 돌릴 시그널링 서버 (libwebrtc 없이 가볍게 빌드됨)
deploy/signaling/          서버 PC에 시그널링 서버를 설치하고 업데이트하는 스크립트와 systemd 서비스
spikes/libwebrtc-p2p/      1단계 첫 확인: LiveKit 서버 없이 libwebrtc P2P가 되는지 본 실험
.github/workflows/ci.yml   macOS, Windows, Linux 빌드·테스트와 의존성 취약점 검사
.github/workflows/signaling-release.yml   서버 PC가 받아 쓸 서버 실행 파일을 만들어 릴리스에 올림
```

앱(`crates/app`)은 화면을 그리는 일만 하고 나머지는 모두 `jojal-core`가 맡기 때문에,
UI를 바꾸거나 모바일로 옮겨도 코어는 그대로 씁니다. 화면 모양은 `crates/app/ui/app.slint` 한 파일에 있습니다.

## 1단계: 터미널에서 1:1 음성 통화해 보기

같은 공유기(같은 집, 같은 와이파이)에 있는 컴퓨터 두 대로 시험합니다.
서로 다른 집끼리는 시그널링 서버를 인터넷에 열고 STUN/TURN(coturn)을 서버 PC에 올린 뒤에 됩니다(다음 작업).

### 준비 (두 컴퓨터 모두)

1. Rust를 설치합니다: [rustup.rs](https://rustup.rs)
2. 저장소를 받아 빌드합니다. 처음에는 libwebrtc 미리 빌드된 파일(100~260MB)을 내려받아서 몇 분 걸립니다.

   ```sh
   git clone https://github.com/mojunsul/jojal.git
   cd jojal
   cargo build --release -p jojal-cli -p jojal-signaling
   ```

   실행 파일은 `target/release/jojal`(Windows는 `jojal.exe`)입니다. 아래에서는 `jojal`로 줄여 씁니다.
   macOS, Windows는 추가 준비가 없습니다. Linux는 [아래](#linux에서-빌드할-때)를 보세요.

### 1. 시그널링 서버 켜기 (한 대에서만)

**서버 PC에 계속 켜 두려면** [deploy/signaling](deploy/signaling/README.md)을 따라 하세요. 다 만들어진 파일만 받으므로 빌드하지 않고,
한 번 설치하면 이 절은 건너뛰어도 됩니다. 아래는 서버 PC 없이 잠깐 시험할 때 쓰는 방법입니다.

둘 중 한 컴퓨터에서 서버를 켭니다. 서버는 서로를 찾아 주는 일만 하고, 통화 음성은 거치지 않습니다.

```sh
target/release/jojal-signaling          # 기본: 0.0.0.0:8787
```

이 컴퓨터의 공유기 안 IP 주소를 확인해 둡니다.

- macOS: `ipconfig getifaddr en0`
- Windows: `ipconfig` 에서 "IPv4 주소"

Windows에서 `jojal-signaling`이나 `jojal`을 처음 실행할 때 방화벽이 물어보면 "개인 네트워크"를 허용하세요.

### 2. 서로 친구 추가하기

각자 자기 공개키를 확인합니다. 처음 실행하면 이 컴퓨터의 신원 키를 만듭니다.

```sh
jojal id
```

화면에 나온 `jojal friend add <내 이름> <공개키>` 줄을 상대에게 보내고, 받은 줄을 실행합니다.

```sh
jojal friend add 민수 kQ3x...(43자)
jojal friend list
```

친구 목록에 있는 공개키하고만 연결됩니다. 방 이름을 알아도 친구가 아니면 연결되지 않습니다.

### 3. 통화하기

두 컴퓨터에서 같은 서버 주소와 같은 방 이름으로 실행합니다.

```sh
jojal call --server ws://192.168.0.10:8787 --room 우리방
```

- 둘 다 들어오면 `✅ 민수 님과 직접 연결됐어요`가 나오고, 말하면 들립니다.
- 한 줄을 입력하고 Enter를 치면 채팅으로 갑니다.
- 끝낼 때는 `/quit` 또는 Ctrl+C.
- 이어폰 없이 스피커로 해도 됩니다. libwebrtc의 에코 제거, 잡음 억제, 자동 음량이 켜져 있습니다.
- macOS는 처음에 터미널 앱의 마이크 권한을 물어봅니다. 허용해야 내 소리가 갑니다.
- 마이크나 스피커를 바꾸려면 `jojal devices`로 번호를 보고 `--mic 1 --speaker 0`처럼 줍니다.
- 마이크가 없는 컴퓨터에서는 `--tone`을 붙이면 마이크 대신 삐 소리(0.5초 울림, 0.5초 쉼)를 보냅니다. 상대 소리는 그대로 스피커로 들립니다. 높이는 `--tone 880`처럼 Hz로 바꿀 수 있습니다.

같은 컴퓨터에서 신원 두 개로 시험하려면 `--home`으로 폴더를 나눕니다(예: `jojal --home /tmp/a id`).
문제를 볼 때는 `RUST_LOG=jojal_core=debug,libwebrtc=warn jojal call ...`로 자세한 로그를 켭니다.

### 보안에서 지금 되는 것

- 기기마다 ed25519 신원 키가 있고(`jojal id`), 친구 추가는 공개키를 직접 주고받는 방식입니다.
- 시그널링 서버에 들어갈 때 서버가 준 임의 값에 서명해 키를 가졌음을 보입니다.
- SDP와 ICE 후보는 모두 보낸 사람의 신원 키로 서명됩니다. SDP 안의 DTLS 인증서 지문도 서명되므로,
  서버가 지문을 바꿔치기해 통화를 가로챌 수 없습니다. 통화 음성은 DTLS-SRTP로 두 기기 사이에서만 암호화됩니다.
- 재전송(같은 메시지를 다시 보내기), 다른 방·다른 사람에게 온 메시지, 시각이 크게 어긋난 메시지는 버립니다.
- 서버는 접속 수, 메시지 크기(64KB), 메시지 속도, 방 인원(8명)에 상한이 있습니다.

아직 안 되는 것: 시그널링 서버와의 연결이 암호화(wss)되지 않습니다. 메시지가 서명되어 있어 가로채기는 막지만,
누가 어느 방에 들어왔는지는 같은 네트워크에서 보일 수 있습니다. 집 밖에서 접속하게 열 때 HTTPS(TLS)를 붙입니다.

### Quick start (English)

```sh
cargo build --release -p jojal-cli -p jojal-signaling
target/release/jojal-signaling                     # on one machine, listens on 0.0.0.0:8787
jojal id                                           # on both: show your public key
jojal friend add <name> <their-key>                # on both: add each other
jojal call --server ws://<server-ip>:8787 --room myroom
```

Type a line to chat, `/quit` or Ctrl+C to hang up. Only keys in your friend list can connect.
Same local network only for now; calls between homes need the signaling server on the internet plus STUN/TURN (`--ice`).

### Linux에서 빌드할 때

미리 빌드된 libwebrtc가 Chromium의 libc++로 만들어져서 clang 21 이상이 필요합니다(Ubuntu 24.04 기본은 clang 18).

```sh
sudo apt-get install libglib2.0-dev libx11-dev libxext-dev
wget https://apt.llvm.org/llvm.sh && sudo bash llvm.sh 21
CC=clang-21 CXX=clang++-21 cargo build --release -p jojal-cli -p jojal-signaling
```

시그널링 서버만 빌드할 때는 libwebrtc가 필요 없어서 이 준비 없이 `cargo build --release -p jojal-signaling`로 됩니다.

## 2단계: 앱 화면으로 통화하고 1080p 영상 표시 재 보기

2단계 목표는 두 가지입니다. Slint로 통화 화면을 만들고, Slint가 1080p 30fps 영상을 끊김 없이 그리는지 재서
UI를 Slint로 확정할지 정합니다(끊기면 Flutter로 같은 화면을 만들어 비교). 영상 통화와 화면 공유는 3단계라,
지금은 실제 영상 대신 **시험 영상**을 띄워서 잽니다.

### 빌드

Slint가 Rust 1.95 이상을 요구합니다. 오래된 Rust면 먼저 `rustup update`를 실행하세요.

```sh
cargo build --release -p jojal-app
```

실행 파일은 `target/release/jojal-app`(Windows는 `jojal-app.exe`)입니다.
신원 키와 친구 목록은 CLI(`jojal`)와 같은 폴더를 쓰므로, 1단계에서 추가한 친구가 그대로 보입니다.

### 앱으로 통화하기

1. 1단계처럼 한 컴퓨터에서 시그널링 서버를 켭니다: `target/release/jojal-signaling`
2. 앱을 켭니다: `target/release/jojal-app`
3. 왼쪽에서 친구를 확인합니다. 없으면 상대 공개키와 이름을 넣고 **추가**. 내 공개키는 **복사** 버튼으로 복사해 상대에게 보냅니다.
4. 서버 주소(예: `ws://192.168.0.10:8787`)와 방 이름을 넣고 **통화 시작**.
   상대는 앱이든 CLI(`jojal call ...`)든 상관없습니다.
5. 연결되면 가운데 칸이 초록 테두리로 바뀌고, 오른쪽에서 채팅할 수 있습니다.
   **음소거**를 누르면 상대에게 소리가 가지 않습니다. **끊기**로 끝냅니다.

- 마이크·스피커는 왼쪽 **소리**에서 고릅니다. 마이크가 없는 컴퓨터는 **마이크 대신 시험음 보내기**를 켜세요(CLI의 `--tone`과 같음).
- 서버 주소, 방 이름, 장치 선택은 다음에 켤 때 그대로 남아 있습니다(신원 키 폴더의 `app.json`).
- 같은 컴퓨터에서 신원 두 개로 시험하려면 `--home`으로 폴더를 나눕니다: `jojal-app --home /tmp/a`
- 터미널 창이 함께 뜨는데, 측정 결과와 로그를 보려고 2단계에서는 일부러 남겨 두었습니다.

### 1080p 영상 표시 재기

앱의 **정보** 창에서 1080p 영상 표시 시험을 **켜기**로 켜면 가운데에 1080p 30fps 시험 영상이 뜨고, 왼쪽 위에 숫자가 1초마다 바뀝니다.
옆의 목록에서 영상 종류를 고를 수 있습니다. (M3에서 아래 조작 줄을 화면 공유가 쓰게 되어 정보 창으로 옮겼습니다.)

- **시험 영상 (화면 표시만):** 영상을 만들어 RGBA로 바꾼 뒤 바로 화면에 넣습니다. **UI가 그리는 성능**만 봅니다.
- **압축해서 되돌려 받기:** 같은 영상을 이 컴퓨터 안의 연결 두 개로 실제로 압축(VP8 등)해 보내고 받아서 풉니다.
  3단계에서 상대 화면 공유를 받을 때와 같은 길이라, 복호화까지 포함한 비용과 지연을 봅니다.

화면을 보는 대신 정해진 시간만 재고 결과를 출력하게 할 수도 있습니다.

```sh
target/release/jojal-app --bench                       # 시험 영상, GPU 그리기, 15초
target/release/jojal-app --bench --source loopback     # 압축해서 되돌려 받기
target/release/jojal-app --bench --renderer software   # GPU 대신 CPU로 그리기 (비교용)
target/release/jojal-app --bench --report mac.json     # 결과를 JSON으로도 저장
```

`--size 1280x720`, `--fps 60`, `--seconds 30`으로 조건을 바꿀 수 있습니다. 처음 2초는 예열이라 빼고 잽니다.

| 항목 | 뜻 |
| --- | --- |
| 표시 fps | 화면에 실제로 그려진 서로 다른 프레임 수(초당). 목표 30에 가까워야 함 |
| 버린 프레임 | 화면이 그리기 전에 다음 프레임이 와서 건너뛴 수 |
| 프레임 간격, 끊김 | 새 프레임이 그려진 간격. 목표 간격(33ms)의 1.5배보다 길면 끊김 1번 |
| 지연 | 영상이 만들어진(되돌려 받기는 보낸) 때부터 화면에 그려질 때까지 |
| RGBA 변환 | 영상 프레임(I420)을 화면용 RGBA로 바꾸는 시간 |
| CPU | 앱 전체의 CPU 사용률. 100%가 코어 하나 |
| 메모리 | 앱이 실제로 쓰는 메모리 |
| 판정 | 표시 fps가 목표의 95% 이상, 끊김이 1% 미만, 간격 95%가 목표의 1.5배 안이면 "끊김 없음" |

화면 위쪽 왼편의 흰·검은 칸은 프레임 번호(2진수)이고, 가운데 흰 상자가 튀면 눈으로도 끊김이 보입니다.
CPU 그리기(`--renderer software`)는 "다 그렸다" 신호가 없어서, 지연을 UI에 넣은 시각까지만 잽니다.
GPU를 열지 못하면 앱이 알아서 CPU 그리기로 바꾸고, 결과의 "그리기" 줄에 그렇게 적습니다.

### 실측 결과와 결론 (2026년 12월 27일)

`jojal-app --bench`로 1080p 시험 영상을 GPU(OpenGL) 그리기로 15초씩 쟀습니다.

| 기기 | 목표 | 표시 fps | 끊김 | 지연 평균 | CPU | 메모리 |
| --- | --- | --- | --- | --- | --- | --- |
| MacBook Air (Apple 실리콘, 8코어) | 60fps | 60.0 | 0번 | 20.6ms | 54% | 132MB |
| Windows PC (12코어) | 60fps | 60.0 | 0번 | 5.6ms | 48% | 167MB |
| Windows PC (12코어) | 120fps | 120.0 | 9번 (0.5%) | 5.4ms | 90% | 128MB |

설계 문서의 기준(1080p 30fps 끊김 없음)을 Mac과 Windows 모두 60fps에서 넘어서, **UI는 Slint로 확정**합니다.
Flutter로 바꿀 필요가 없습니다.

참고: GitHub Actions의 Mac 러너(가상 머신)에서는 GPU 그리기가 3.6fps까지 떨어졌지만, 실제 Mac에서는 문제가 없어
가상 머신의 그래픽 한계로 봅니다. 앱 크기(release)는 Mac 28MB, Windows 37MB, Linux 41MB이고,
절반 정도는 3단계에서도 필요한 libwebrtc(영상 코덱 포함)입니다.

### Linux에서 앱을 빌드할 때

1단계 준비에 더해 화면 라이브러리가 필요합니다.

```sh
sudo apt-get install libxkbcommon-dev libxkbcommon-x11-0 libfontconfig1-dev libegl1
```

### Slint 라이선스

Slint는 GPL-3.0 또는 무료 로열티 프리 라이선스 중 하나를 골라 씁니다. 로열티 프리 라이선스는 앱 안에
"Made with Slint" 표시(Slint의 `AboutSlint`)를 보여 주는 조건이 있어서, 앱의 **정보** 버튼에 넣어 두었습니다.
오픈소스로 할지 정할 때 함께 정하면 됩니다.

## M3: 1:1 화면 공유 해 보기

통화 중에 창 하나나 화면 전체를 상대에게 보여 줍니다. 앱에서는 아래 조작 줄의 **화면 공유** 버튼으로,
터미널에서는 `jojal call ... --share`나 통화 중 `/share`로 켭니다.

- **기본은 "창 하나" 공유:** Mac은 macOS가 띄우는 고르기 화면에서 창을 고르고(macOS 14 이상), Windows는 목록에서 고릅니다.
- **화질:** 기본은 최대 1920x1080(큰 화면은 비율을 지키며 줄임), 30fps, 최대 3Mbps입니다. 업로드가 모자라면
  libwebrtc 혼잡 제어가 잰 업로드에 맞춰 해상도와 프레임을 자동으로 낮춥니다.
- **코덱:** H.264를 먼저 씁니다. Mac은 VideoToolbox 하드웨어 인코더를, Windows는 OpenH264 소프트웨어 인코더를 씁니다
  (지금 쓰는 libwebrtc 빌드에 Windows 하드웨어 인코더가 없음).
- 공유하는 동안 앱 무대 위에 빨간 **내 화면을 공유하고 있어요** 표시가 항상 뜨고, 그 안의 **멈추기**로 끌 수 있습니다.

### 준비

```sh
cargo build --release -p jojal-cli -p jojal-signaling -p jojal-app
```

**Mac은 화면 기록 권한이 필요합니다.** 처음 공유하거나 `jojal sources`를 실행하면 권한을 물어봅니다.
시스템 설정 > 개인정보 보호 및 보안 > **화면 및 시스템 오디오 기록**(macOS 14 이하는 **화면 기록**)에서 쓰는 프로그램을 켜 주세요.

- 터미널에서 `jojal`이나 `jojal-app`을 실행했다면 **터미널**(또는 iTerm 등)을 켭니다.
- 켠 뒤에는 그 프로그램을 **완전히 끄고 다시 열어야** 권한이 적용됩니다.
- 목록에 없으면 아래 **+** 버튼으로 터미널 앱을 추가합니다.

Windows는 따로 할 일이 없습니다.

### 1. 한 대에서 먼저 확인하기

```sh
target/release/jojal codecs                       # 쓸 수 있는 영상 인코더 (하드웨어 여부)
target/release/jojal sources                      # 공유할 수 있는 화면과 창 번호
target/release/jojal capture-test --share-source screen --seconds 5 --snapshot snap.bmp
target/release/jojal share-bench --share-source screen --seconds 20
```

- `capture-test`는 캡처만 돌려 실제로 찍히는 fps와 CPU를 보고, 마지막 화면을 `snap.bmp`로 저장합니다. 그림을 열어 제대로 찍혔는지 보세요.
- `share-bench`는 이 컴퓨터 안에서 화면 공유 전체(캡처 → 압축 → 전송 → 풀기)를 돌려 비트레이트, 인코더, CPU를 잽니다.
  CPU는 보내는 쪽과 받는 쪽을 합친 값입니다. 잴 동안 창을 움직이거나 영상을 틀어 두면 실제 사용에 가깝습니다.
- Mac에서 `--share-source picker`(기본)를 쓰면 macOS 고르기 화면이 뜹니다. 창을 골라야 측정이 시작됩니다.
- 창 하나만 재려면 `jojal sources`로 번호를 보고 `--share-source window --share-id 번호`를 씁니다.

**Windows에서 부탁:** 아래 두 줄의 결과(마지막 "결과" 부분)를 알려 주세요. OpenH264의 CPU 사용이 크면
VP8을 기본으로 바꾸거나 Media Foundation 하드웨어 인코더를 붙일지 이 숫자로 정합니다.

```sh
target/release/jojal share-bench --share-source screen --seconds 20 --share-codec h264
target/release/jojal share-bench --share-source screen --seconds 20 --share-codec vp8
```

### 2. 두 대로 화면 공유하기 (Mac ↔ Windows)

1. 한 대(예: Mac)에서 시그널링 서버를 켭니다: `target/release/jojal-signaling`
2. 두 대 모두 앱을 켜고(`target/release/jojal-app`) 같은 서버 주소, 같은 방 이름으로 **통화 시작**.
   마이크가 없는 Windows는 **마이크 대신 시험음 보내기**를 켭니다.
3. 연결되면 Mac에서 아래 조작 줄의 대상을 고르고 **화면 공유**를 누릅니다.
   - "창 고르기 (macOS)": macOS 고르기 화면에서 창을 고릅니다.
   - ↻를 누르면 창과 화면 목록을 읽어 콤보 박스에 넣습니다.
   - fps는 30이 기본입니다. 영상이나 게임을 보여 줄 때만 60을 고르세요(업로드가 1.5~2배).
4. Windows 앱 무대에 Mac 화면이 뜨고, 왼쪽 위에 받는 해상도·fps·비트레이트·코덱이 보입니다.
   Mac 앱에는 아래쪽에 보내는 숫자(목표 비트레이트, 인코더, 업로드 여유)가 보입니다.
5. 반대로 Windows에서 공유해 Mac에서 봅니다.

터미널로 하려면 앱 대신 아래처럼 실행합니다. 5초마다 보내기·받기 숫자와 이 프로그램의 CPU가 찍힙니다.

```sh
# 공유하는 쪽
target/release/jojal call --server ws://192.168.0.10:8787 --room 우리방 --share --share-source screen
# 보는 쪽 (마이크 없으면 --tone)
target/release/jojal call --server ws://192.168.0.10:8787 --room 우리방 --tone
```

통화 중에 `/share`로 켜고 `/unshare`로 끕니다.

### 무엇을 재서 알려 주면 되나

M3가 끝나는 조건은 **1080p 30fps를 3Mbps 이하로 보내기**와 **공유하는 쪽 CPU를 낮게 유지하기**입니다.
두 대로 공유하면서 아래를 적어 주세요 (앱 숫자나 터미널 숫자 어느 쪽이든).

| 항목 | 어디서 보나 |
| --- | --- |
| 보내는 해상도, fps, 비트레이트 | 공유하는 쪽 "보내기 …" 줄 |
| 인코더와 하드웨어 여부 | 같은 줄 (예: `VideoToolbox(하드웨어)`, `OpenH264`) |
| 화질을 낮춘 까닭 | 같은 줄 끝의 "대역폭/CPU 때문에 낮춤" (없으면 안 낮춘 것) |
| 받는 fps, 멈춤 횟수 | 보는 쪽 "받기 …" 줄 |
| 공유하는 쪽 CPU | 터미널의 "[이 프로그램] CPU", 앱은 작업 관리자/활동 모니터 |

문서나 코드를 띄운 창, 영상을 틀어 둔 창을 각각 1분쯤 공유해 보면 차이가 잘 보입니다.

### 화면 공유 옵션 (CLI)

| 옵션 | 뜻 |
| --- | --- |
| `--share-source window\|screen\|picker\|test` | 공유 대상. 기본은 Mac `picker`, 다른 OS `window`. `test`는 화면 대신 시험 영상 |
| `--share-id 번호` | 화면이나 창 번호 (`jojal sources`로 확인) |
| `--share-fps 30` | 1초에 찍는 장 수 (1~60) |
| `--share-max 1920x1080` | 이보다 큰 화면은 비율을 지키며 줄임 |
| `--share-no-cursor` | 마우스 커서를 찍지 않음 |
| `--share-codec auto\|h264\|vp8\|vp9\|av1` | 먼저 쓸 코덱. 실제 코덱은 두 기기가 협상해서 정함 |
| `--share-quality balanced\|sharp\|smooth` | 업로드가 모자랄 때: 골고루 / 해상도 유지(글자 선명) / 프레임 유지 |
| `--share-max-kbps 3000` | 최대 비트레이트 |

### 아직 안 되는 것

- Windows 하드웨어 인코딩(지금은 OpenH264 소프트웨어). 실측 숫자를 보고 정합니다.
- 캡처·디코딩 프레임을 GPU 텍스처로 바로 넘기기(지금은 CPU 메모리로 한 번 바꿔서 넘김).
- 화면 공유에 컴퓨터 소리(시스템 오디오) 함께 보내기.
- 업로드가 모자랄 때 다른 참가자를 거쳐 전달하는 포워딩은 M5입니다 (그룹 통화와 그룹 화면 공유는 아래 M4).

## M4: 그룹 통화 해 보기 (최대 8명)

같은 서버 주소, 같은 방 이름으로 들어온 친구 모두와 서로 직접 연결합니다(풀 메시). 친구는 서로 친구 목록에 있어야 합니다.
화면 공유는 한 명이 켜면 나머지 모두에게 갑니다. 공유하는 사람은 친구마다 따로 인코딩해 보내서, 친구마다 그 회선에 맞는 화질이 갑니다.

- **앱:** 연결된 친구마다 칸이 하나씩 생깁니다(1명 가득, 2~4명 2열, 5~7명 3열). 누가 공유하면 공유 화면 오른쪽 위에 "OO 님의 화면"이 뜹니다.
- **종단 간 암호화:** 소리와 영상 프레임을 각자 자기 키로 한 번 더 암호화합니다(AES-GCM). 친구 칸과 터미널에 **종단 간 암호화됨**이 보이면 잘 되고 있는 것입니다.
  누가 들어오거나 나가면 키를 바꿉니다. 이 버전 전의 프로그램과는 서로 소리가 들리지 않으니 모든 기기를 같은 버전으로 맞춰 주세요.
- **방장:** 방에 가장 먼저 들어온 사람입니다. 방장은 친구를 내보낼 수 있고(앱: 친구 칸의 **내보내기**, 터미널: `/kick 이름`), 그 친구는 이번 통화에서 다시 연결되지 않습니다.
- **차단:** 앱은 친구 칸의 **차단**, 터미널은 통화 중 `/block 이름`이나 `jojal friend block 이름`. 친구 목록에서 빠지고 같은 방에 있어도 연결하지 않습니다. `jojal friend unblock 이름`으로 풀고 친구로 다시 추가합니다.
- **메시지 제한:** 친구 한 명당 채팅·제어 메시지를 초당 20개까지만 받습니다. 넘치면 버리고 한 번 알려 줍니다.

### 1. 세 명 이상으로 통화하기

1. 한 대에서 시그널링 서버를 켭니다: `target/release/jojal-signaling`
2. 모든 기기가 서로를 친구로 추가합니다 (`jojal friend add 이름 공개키`, 앱은 왼쪽 친구 칸).
   기기가 두 대뿐이면 한 대에서 `--home`으로 신원을 하나 더 만들어 세 번째 사람으로 씁니다.
   ```sh
   target/release/jojal --home ~/jojal-셋째 id
   target/release/jojal --home ~/jojal-셋째 call --server ws://192.168.0.10:8787 --room 우리방 --tone 600
   ```
3. 모두 같은 방 이름으로 **통화 시작**(또는 `jojal call`). 친구 칸이 늘어나고, 상태 줄에 "N명과 통화 중"과 방장이 보입니다.
4. 한 명이 화면을 공유하면 나머지 모두의 무대에 뜹니다. 공유하는 쪽 터미널에는 친구별 "[내 화면 → 이름]" 줄이 따로 찍힙니다.
5. 방장이 한 명을 내보내 보고, 누가 나갔다 다시 들어와도 소리가 계속 들리는지(키를 바꾼 뒤에도) 봅니다.

### 2. IP 숨기기 (TURN 서버가 있을 때)

친구에게 내 IP 대신 TURN 서버(서버 PC) 주소만 보이게 합니다. 항상 TURN을 거치므로 지연이 조금 늘고 서버 PC의 업로드를 씁니다.

```sh
target/release/jojal call --server ws://192.168.0.10:8787 --room 우리방 \
  --hide-ip --ice turn:192.168.0.10:3478 --ice-username 사용자 --ice-password 비밀번호
```

TURN 주소 없이 `--hide-ip`를 주면 바로 오류가 납니다. 서버 PC에 coturn을 띄우는 방법은 서버 PC 배포 때 정리합니다. 앱에는 아직 TURN 입력 칸이 없습니다.

### 3. 기기를 잃어버렸을 때 대비하기

기기마다 한 번, 그 기기가 내 손에 있을 때 **키 폐기 증명서**를 만들어 다른 곳(휴대폰 메모, 종이)에 보관해 두세요.

```sh
target/release/jojal revoke-cert --out jojal-폐기증명서.txt
```

그 기기를 잃어버리면 다른 기기에서:

```sh
# 서버 PC의 시그널링 서버가 그 키로는 방에 들어오지 못하게 함 (방에 있으면 내보냄)
target/release/jojal revoke jojal-폐기증명서.txt --server ws://서버PC주소:8787
```

친구들에게는 증명서 파일을 보내 `jojal revoke 파일`을 실행해 달라고 합니다. 친구 목록에서 그 키가 "(폐기된 기기)"로 차단됩니다.
서버 PC에 [deploy/signaling](deploy/signaling/README.md)으로 설치한 서버는 다시 켜거나 업데이트해도 폐기 목록이 남습니다.
직접 켤 때는 `jojal-signaling --revoked 폐기목록.txt`로 켜야 남습니다.
증명서는 그 키의 주인만 만들 수 있어서 남이 내 키를 폐기할 수 없습니다. 증명서가 새면 누구나 그 키를 폐기할 수는 있지만, 키를 훔치거나 나인 척할 수는 없습니다.

### 4. 한 대에서 그룹 통화 측정하기

```sh
target/release/jojal group-bench --peers 5 --share-source test --seconds 600 --every 30
```

이 컴퓨터 안에서 5명이 서로 다른 시험음을 보내고 한 명이 화면을 공유합니다. 간격마다 공유자의 친구별 업로드와 합계,
친구별 받은 화면 fps, 소리 프레임/초(정상 100), CPU와 메모리를 보여 주고 끝에 요약을 냅니다. CPU는 5명 몫을 더한 값입니다.
M4가 끝나는 조건(5명 음성 + 1명 공유 1시간 안정)은 `--seconds 3600`으로 봅니다.

클라우드 리눅스(4코어, GPU 없음, OpenH264)에서 5명, 시험 영상 1080p 30fps로 1시간 돌린 값:
공유자 업로드 친구당 약 1.55Mbps(4명 합 평균 6.2Mbps, 최대 6.3Mbps), 받은 화면 가장 낮은 친구 평균 29.9fps,
소리 1초에 100프레임 유지(가장 긴 틈 99ms), 1시간 동안 연결 끊김 0번, 화면 멈춤 4명 합쳐 5번, 메모리 267MB → 274MB, CPU 약 290%(5명 합).

### 무엇을 재서 알려 주면 되나 (M4)

| 항목 | 어디서 보나 |
| --- | --- |
| 모두 연결되는 데 걸린 시간 | "직접 연결됐어요 (…ms)" |
| 공유자의 친구별 업로드와 "낮춘 까닭" | 공유하는 쪽 "[내 화면 → 이름]" 줄. "대역폭"이 자주 보이면 업로드가 모자란 것(M5 판단 근거) |
| 종단 간 암호화 표시 | 친구 칸 또는 "🔒 … 종단 간 암호화됨" |
| 누가 나갔다 들어온 뒤 소리 | 키를 바꾼 뒤에도 계속 들리는지 |
| 공유자 CPU | "[이 프로그램] CPU", 앱은 작업 관리자/활동 모니터 |

### 아직 안 되는 것 (M4)

- 앱에서 IP 숨기기, 폐기 증명서 만들기·적용(지금은 터미널만). 화면 디자인은 M6에서 다시 합니다.
- 방장을 넘기거나 정하는 기능(지금은 가장 먼저 들어온 사람).
- 사이멀캐스트(한 번에 여러 화질로 보내기, #50)는 넣지 않았습니다. 메시에서는 친구마다 인코더가 따로 있어 친구 회선마다 화질이 이미 따로 맞춰지기 때문입니다.
  대신 공유자 CPU가 친구 수만큼 듭니다. 한 사람이 여러 친구에게 대신 넘겨 주는 M5 포워딩에서 다시 봅니다.
- 공유자의 업로드가 모자랄 때 다른 참가자가 대신 넘겨 주기는 M5입니다.

## M5: 참가자가 화면을 대신 넘겨 주기

그룹 통화에서 화면을 공유하는 사람은 친구마다 따로 보냅니다(M4). 친구가 많거나 업로드가 느리면 모두에게 보낼 만큼
업로드가 모자랍니다. 그럴 때 업로드가 가장 넉넉한 참가자(**포워더**)가 받은 화면을 몇몇 친구에게 대신 넘겨 줍니다.
서버 PC는 넘겨 주지 않습니다.

- **암호문 그대로 넘깁니다.** 포워더는 받은 프레임을 풀거나 다시 압축하지 않고, 공유한 사람의 키로 암호화된 그대로 보냅니다.
  그래서 포워더 CPU가 거의 들지 않고 화질도 떨어지지 않습니다. 넘겨받는 친구는 공유한 사람의 키로 풉니다.
  포워더도 같은 방 참가자라 원래 그 화면을 보고 있으니, 넘겨 준다고 새로 보이는 것은 없습니다.
- **대신 친구마다 화질을 따로 맞추지 못합니다.** 포워더를 거치는 친구는 포워더가 받는 화질을 그대로 받습니다.
- **언제 켜지나:** 공유하는 사람의 업로드가 모자랄 때, 또는 공유하는 사람과 TURN(서버 PC)으로만 이어지는 친구가 있을 때.
  업로드가 모자란지는 `--upload-mbps`로 알려 준 값이 있으면 그 값으로, 없으면 libwebrtc가 대역폭 때문에 화질을 낮추는 상태가
  6초 이어질 때 판단합니다. 한 번 켜지면 그 공유 동안은 이어 갑니다.
- **누가 맡나:** 공유하지 않고, 공유하는 사람과 직접 이어진 참가자 중 업로드가 가장 큰 사람. 참가자는 자기 업로드를 2초마다 재서
  서로 알립니다. 아직 대략 값뿐이면 후보에게 2MB쯤 짧게 보내 봐서 잽니다(30초에 한 번까지).
- **넘겨주기:** 포워더가 나가거나 넘길 수 없게 되면 바로 다음 사람에게 넘깁니다. 더 나은 사람이 생기면 10초 지켜보고 30% 넘게
  나을 때만 바꿉니다. 넘기는 동안 화면이 잠깐(키프레임 하나 정도) 멈출 수 있습니다.
- **TURN 화질 제한:** TURN(서버 PC)을 거쳐 보내는 화면은 720p, 1.5Mbps까지로 줄입니다. IP 숨기기(`--hide-ip`)를 켠 사람이 공유하면
  보는 사람 모두 720p로 받습니다. 서버 PC의 업로드를 아끼려는 것입니다.

### 1. 세 대로 포워딩 해 보기

기기가 두 대뿐이면 한 대에서 `--home`으로 신원을 하나 더 만들어 세 번째 사람으로 씁니다(M4의 1번 참고).
같은 집 와이파이는 업로드가 넉넉해서 저절로는 잘 켜지지 않으니, 공유하는 사람의 업로드를 작게 알려 줘서 켭니다.
화면 공유 기본 최대 비트레이트가 3Mbps라 친구 둘에게 직접 보내려면 7.5Mbps쯤 필요합니다.

```sh
# 공유하는 사람: 업로드를 4Mbps로 알림 → 한 명에게만 직접 보낼 수 있음
target/release/jojal call --server ws://192.168.0.10:8787 --room 우리방 --upload-mbps 4
# 나머지 두 사람
target/release/jojal call --server ws://192.168.0.10:8787 --room 우리방 --upload-mbps 50 --tone
```

1. 공유하는 사람이 `/share`. 몇 초 뒤 모두의 터미널에 "🔀 OO 님 화면: △△ 님이 □□에게 대신 보내요"가 찍힙니다.
2. 공유하는 쪽 "[내 화면 → □□]" 줄의 업로드가 거의 0이 되고, 포워더 쪽에서 □□에게 보내는 양이 늘어나는지 봅니다.
3. □□의 무대에 화면이 계속 나오는지 봅니다. 포워더가 통화를 끊으면 바로 직접 보내기로 돌아오거나 다음 사람이 맡습니다.
4. 통화 중 `/uplink`로 참가자별 업로드(대략/잰 값/직접 정함)를 봅니다.

### 무엇을 재서 알려 주면 되나 (M5)

| 항목 | 어디서 보나 |
| --- | --- |
| 포워딩이 켜지기까지 걸린 시간 | `/share` 뒤 "🔀 … 대신 보내요"가 찍히기까지 |
| 넘겨받는 친구의 화면 | 끊기지 않는지, 포워더가 나간 뒤 다시 나오기까지 몇 초인지 |
| 공유자와 포워더의 업로드 | 각자 "[내 화면 → 이름]" 줄, `/uplink` |
| 포워더 CPU | "[이 프로그램] CPU". 넘기기 전과 거의 같아야 합니다 |

### libwebrtc 패치

받은 화면을 풀기 전에 꺼내려고 webrtc-sys(LiveKit Rust 바인딩)에 C++ 170줄쯤을 더했습니다. libwebrtc는 미리 빌드된 그대로 씁니다.
고친 사본은 `vendor/`에 있고, 무엇을 고쳤는지와 판을 올리는 법은 [vendor/PATCHES.md](vendor/PATCHES.md)에 있습니다.

### 아직 안 되는 것 (M5)

- 앱 화면에는 포워딩 상태가 아직 안 나옵니다(터미널만). M6 화면 디자인 때 넣습니다.
- 포워더는 한 명만 둡니다. 포워더의 업로드도 모자라면 남는 친구는 공유한 사람이 직접 보내고 "화질이 낮아질 수 있어요"를 알립니다.
- 프레임 암호화는 M4에서 넣은 LiveKit FrameCryptor(AES-GCM) 그대로입니다. SFrame(RFC 9605, #59) 형식으로 바꾸지는 않았습니다.
  포워더가 암호문을 그대로 넘기는 데는 지금 방식으로 충분해서입니다.

## 개발

Rust stable이 필요합니다 ([rustup](https://rustup.rs)으로 설치). Rust 1.85 이상, 앱(`jojal-app`)은 1.95 이상.

```sh
cargo build --workspace     # 빌드
cargo test --workspace      # 테스트 (두 피어가 로컬 시그널링 서버를 거쳐 통화하는 테스트 포함)
cargo fmt --all             # 포맷
cargo clippy --workspace --all-targets -- -D warnings   # 린트
```

Windows는 libwebrtc가 C 런타임을 정적으로(/MT) 링크하므로 `.cargo/config.toml`에서 Rust도 `+crt-static`으로 맞춥니다.
`RUSTFLAGS` 환경 변수를 쓰면 이 설정이 덮어써지니 주의하세요.

## 단계별 계획

0. **준비:** 저장소, 워크스페이스, CI
1. **1:1 음성 (CLI):** 신원 키, 친구 추가, libwebrtc 직접 연결과 음성, 서버 PC의 시그널링·coturn (같은 공유기 안 통화와 서버 PC 배포까지 됨, 집 밖 접속(wss)과 coturn은 다음)
2. **Slint UI 검증:** 통화 화면과 1080p 영상 표시 성능 측정 (끝: Mac·Windows 모두 1080p 60fps 끊김 없음, Slint 확정)
3. **1:1 화면 공유:** 화면 캡처, 하드웨어 인코딩, 화질 자동 조절
4. **그룹 통화 (최대 8명):** 메시 연결, 그룹 키, simulcast, 차단·강퇴
5. **화면 공유 포워딩:** 업로드가 모자랄 때만 업로드가 좋은 참가자를 거쳐 전달
6. **UI 디자인 다시 만들기:** 지금 Slint 화면은 프로토타입이라 디자인을 새로 뽑아 적용
7. **모바일:** Android 먼저, iOS 다음
