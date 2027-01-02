//! Jojal 신원 키와 시그널링 메시지 형식.
//!
//! 시그널링 서버와 클라이언트(코어)가 함께 쓰는 작은 크레이트다.
//! 서버가 libwebrtc 같은 무거운 의존성을 끌어오지 않도록 코어와 분리했다.
//!
//! - [`identity`]: 기기마다 하나씩 갖는 ed25519 신원 키
//! - [`wire`]: 웹소켓으로 오가는 메시지 형식
//! - [`envelope`]: 피어끼리 주고받는 서명된 시그널(SDP, ICE 후보)
//! - [`handle`]: 사람이 주고받는 이름 `닉네임#태그`
//! - [`color`]: 사람이 고른 새의 색
//! - [`lobby`]: 통화 밖에서 주고받는 서명된 메시지 (접속 알림, 친구 요청, 전화)
//! - [`revoke`]: 기기를 잃어버렸을 때 키를 폐기하는 증명서

pub mod color;
pub mod envelope;
pub mod handle;
pub mod identity;
pub mod lobby;
pub mod revoke;
pub mod wire;

pub use color::{Color, ColorError};
pub use envelope::{Envelope, EnvelopeError, SignalBody, SignedSignal};
pub use handle::{Handle, HandleError, Tag};
pub use identity::{Identity, IdentityError, PublicKey};
pub use lobby::{LobbyBody, LobbySignal, RingAnswer};
pub use revoke::{Revocation, RevocationError};

/// 프로토콜 버전. 서로 호환되지 않게 바뀌면 올린다.
pub const PROTOCOL_VERSION: u32 = 1;

/// 웹소켓 메시지 하나의 최대 크기. SDP 한 개는 보통 수 KB라 넉넉하다.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// 한 방에 들어올 수 있는 최대 인원 (설계 문서의 최대 8명).
pub const MAX_ROOM_PEERS: usize = 8;

/// 방 이름 최대 길이 (문자 수).
pub const MAX_ROOM_NAME_CHARS: usize = 64;

/// 방 이름이 쓸 수 있는 형식인지 본다.
///
/// 글자(한글 포함), 숫자, `-`, `_`만 허용하고 1~64자여야 한다.
pub fn is_valid_room_name(room: &str) -> bool {
    let count = room.chars().count();
    (1..=MAX_ROOM_NAME_CHARS).contains(&count)
        && room
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_names() {
        assert!(is_valid_room_name("우리방"));
        assert!(is_valid_room_name("game-night_2"));
        assert!(!is_valid_room_name(""));
        assert!(!is_valid_room_name("공백 있음"));
        assert!(!is_valid_room_name("a/b"));
        assert!(!is_valid_room_name(&"a".repeat(65)));
    }

    #[test]
    fn room_name_length_limits() {
        assert!(is_valid_room_name("a"));
        assert!(is_valid_room_name(&"가".repeat(MAX_ROOM_NAME_CHARS)));
        assert!(!is_valid_room_name(&"가".repeat(MAX_ROOM_NAME_CHARS + 1)));
    }

    #[test]
    fn limits_shared_by_server_and_app_do_not_change_by_accident() {
        // 서버와 앱이 서로 다른 판이어도 같은 값을 써야 한다.
        assert_eq!(PROTOCOL_VERSION, 1);
        assert_eq!(MAX_MESSAGE_BYTES, 65_536);
        assert_eq!(MAX_ROOM_PEERS, 8);
    }
}
