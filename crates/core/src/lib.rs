//! Jojal 코어 라이브러리.
//!
//! 캡처, 압축, 암호화, 전송 같은 무거운 일은 모두 이 크레이트가 맡고,
//! CLI와 UI는 이 크레이트를 불러 쓰기만 한다.

/// 한 통화에 들어올 수 있는 최대 인원.
pub const MAX_PARTICIPANTS: usize = 8;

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
