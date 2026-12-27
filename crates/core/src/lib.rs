//! Jojal 코어 라이브러리.
//!
//! 캡처, 압축, 암호화, 전송 같은 무거운 일은 모두 이 크레이트가 맡고,
//! CLI와 UI는 이 크레이트를 불러 쓰기만 한다.
//!
//! - [`profile`]: 내 신원 키와 친구 목록 저장
//! - [`signaling`]: 시그널링 서버 클라이언트 (서명된 시그널 주고받기)
//! - [`lobby`]: 통화 밖의 일 (닉네임#태그, 친구 요청, 접속 상태, 전화 걸고 받기)
//! - [`lan`]: 같은 집에서 시그널링 서버 찾기와 앱 안에서 켜기
//! - [`call`]: 통화 엔진 (libwebrtc, 1:1과 최대 8명 메시): 음성, 화면 공유, 채팅
//! - [`audio`]: 시험음 등 소리 도우미
//! - [`capture`]: 화면과 창 캡처 (화면 공유용)
//! - [`share`]: 통화 중 화면 공유 (영상 트랙, 공유 켜고 끄기 알림)
//! - [`quality`]: 화면 공유 화질 (코덱, 비트레이트 상한, 낮추는 방식, 통계)
//! - [`video`]: 시험 영상, 영상 프레임을 RGBA로 바꾸기, 영상 되돌려 받기 시험

pub mod audio;
pub mod call;
pub mod capture;
pub mod lan;
pub mod lobby;
pub mod media_key;
pub mod profile;
pub mod quality;
pub mod relay;
pub mod share;
pub mod signaling;
mod tls;
pub mod video;

pub use jojal_protocol as protocol;
pub use jojal_protocol::{Handle, Identity, PublicKey, Revocation};

/// 한 통화에 들어올 수 있는 최대 인원.
pub const MAX_PARTICIPANTS: usize = jojal_protocol::MAX_ROOM_PEERS;

/// 이 빌드의 버전 문자열.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_not_empty() {
        assert!(!version().is_empty());
    }

    #[test]
    fn max_participants_matches_design() {
        assert_eq!(MAX_PARTICIPANTS, 8);
    }
}
