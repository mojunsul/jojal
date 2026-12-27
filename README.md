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
  cli/         jojal-cli: 터미널에서 1:1 음성 통화 (실행 파일 이름 `jojal`)
  app/         jojal-app: Slint 데스크톱 앱. 통화 화면과 1080p 영상 표시 측정 (2단계)
  signaling/   jojal-signaling: 서버 PC에서 돌릴 시그널링 서버 (libwebrtc 없이 가볍게 빌드됨)
spikes/libwebrtc-p2p/      1단계 첫 확인: LiveKit 서버 없이 libwebrtc P2P가 되는지 본 실험
.github/workflows/ci.yml   macOS, Windows, Linux 빌드·테스트와 의존성 취약점 검사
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
누가 어느 방에 들어왔는지는 같은 네트워크에서 보일 수 있습니다. 서버 PC에 올릴 때 HTTPS(TLS)를 붙입니다.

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

앱 아래쪽 **1080p 시험** 버튼을 누르면 가운데에 1080p 30fps 시험 영상이 뜨고, 왼쪽 위에 숫자가 1초마다 바뀝니다.
옆의 목록에서 영상 종류를 고를 수 있습니다.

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
1. **1:1 음성 (CLI):** 신원 키, 친구 추가, libwebrtc 직접 연결과 음성, 서버 PC의 시그널링·coturn (같은 공유기 안 통화까지 됨, 서버 PC 배포와 coturn은 다음)
2. **Slint UI 검증:** 통화 화면과 1080p 영상 표시 성능 측정 (끝: Mac·Windows 모두 1080p 60fps 끊김 없음, Slint 확정)
3. **1:1 화면 공유:** 화면 캡처, 하드웨어 인코딩, 화질 자동 조절
4. **그룹 통화 (최대 8명):** 메시 연결, 그룹 키, simulcast, 차단·강퇴
5. **화면 공유 포워딩:** 업로드가 모자랄 때만 업로드가 좋은 참가자를 거쳐 전달
6. **UI 디자인 다시 만들기:** 지금 Slint 화면은 프로토타입이라 디자인을 새로 뽑아 적용
7. **모바일:** Android 먼저, iOS 다음
