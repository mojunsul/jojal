# Jojal (조잘)

친구끼리 쓰는 가볍고 빠른 P2P 음성 통화·화면 공유 앱입니다.
통화 내용은 기기끼리 직접 오가고, 상시 서버비 없이 동작하는 것을 목표로 합니다.

## 목표

- **가볍고 빠르게:** 네트워크(통화, 화면 공유)와 화면 그리기 모두
- **플랫폼:** 1차 macOS, Windows · 2차 Android, iOS
- **인원:** 보통 5명 이하, 최대 8명
- **비용:** 상시 서버비 0원. 꼭 필요한 연결 도우미(시그널링, TURN)는 집 미니 PC(G3S)에서
- **보안:** 모든 통화는 종단 간 암호화, 친구로 등록한 사람만 연결

## 기술 스택

| 층 | 선택 |
| --- | --- |
| 코어 | Rust |
| 미디어 엔진 | libwebrtc (LiveKit의 Rust 바인딩). 안 맞으면 str0m |
| NAT 통과 | WebRTC ICE + G3S의 coturn (STUN/TURN) |
| 시그널링·신원 | G3S의 작은 Rust 웹소켓 서버 + 기기별 ed25519 키 서명 |
| 채팅·제어 메시지 | WebRTC 데이터 채널 |
| UI | Slint (2단계에서 검증) |

## 저장소 구조

```
crates/
  core/        jojal-core: 미디어, 연결, 신원, 암호화 등 무거운 일 전부
  cli/         jojal-cli: 1단계 1:1 음성 통화용 명령줄 클라이언트 (실행 파일 이름 `jojal`)
  signaling/   jojal-signaling: G3S에서 돌리는 시그널링 서버
.github/workflows/ci.yml   macOS, Windows, Linux 빌드·테스트와 의존성 취약점 검사
```

UI 앱 크레이트(`crates/app`)는 2단계(Slint UI 검증)에서 추가합니다.
UI는 화면을 그리는 일만 하고 나머지는 모두 `jojal-core`가 맡기 때문에,
UI를 바꾸거나 모바일로 옮겨도 코어는 그대로 씁니다.

## 개발

Rust stable이 필요합니다 ([rustup](https://rustup.rs)으로 설치).

```sh
cargo build --workspace     # 빌드
cargo test --workspace      # 테스트
cargo fmt --all             # 포맷
cargo clippy --workspace --all-targets   # 린트
cargo run -p jojal-cli      # CLI 실행
```

## 단계별 계획

0. **준비:** 저장소, 워크스페이스, CI ← 지금
1. **1:1 음성 (CLI):** 신원 키, 친구 추가, libwebrtc 직접 연결과 음성, G3S 시그널링·coturn
2. **Slint UI 검증:** 통화 화면과 1080p 영상 표시 성능 측정
3. **1:1 화면 공유:** 화면 캡처, 하드웨어 인코딩, 화질 자동 조절
4. **그룹 통화 (최대 8명):** 메시 연결, 그룹 키, simulcast, 차단·강퇴
5. **화면 공유 포워딩:** 업로드가 모자랄 때만 업로드가 좋은 참가자를 거쳐 전달
6. **모바일:** Android 먼저, iOS 다음
