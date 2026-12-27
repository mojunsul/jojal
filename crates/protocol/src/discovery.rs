//! 같은 네트워크(같은 집)에서 시그널링 서버 찾기.
//!
//! 찾는 쪽이 UDP 브로드캐스트로 [`QUERY`]를 보내면, 서버가 자기 웹소켓 포트를 [`Answer`]로 답한다.
//! 질문에도 답에도 닉네임이나 공개키는 없다. 누군가 가짜로 답해도 얻는 것은 "거짓 시그널링 서버"가
//! 되는 것뿐이고, 시그널링 서버는 원래 믿지 않아도 되게 만들어져 있다(모든 메시지가 서명됨).

use serde::{Deserialize, Serialize};

/// 서버의 기본 포트. 웹소켓(TCP)과 찾기(UDP)가 같은 번호를 쓴다.
pub const DEFAULT_PORT: u16 = 8787;

/// 찾는 쪽이 보내는 내용. 답보다 길게 해서, 보낸 주소를 속여 남에게 답을 쏟아붓는 데 쓸모없게 한다.
pub const QUERY: &[u8; 128] = &{
    let head = b"jojal-find-v1\0";
    let mut q = [0u8; 128];
    let mut i = 0;
    while i < head.len() {
        q[i] = head[i];
        i += 1;
    }
    q
};

/// 서버의 답.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// 형식 버전
    pub jojal: u32,
    /// 웹소켓 포트
    pub port: u16,
    /// 서버가 켜질 때마다 정하는 임의 값
    pub server: String,
}

impl Answer {
    pub fn new(port: u16, server: impl Into<String>) -> Self {
        Self {
            jojal: 1,
            port,
            server: server.into(),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("답 직렬화는 실패하지 않음")
    }

    /// 답을 읽는다. 다른 프로그램의 패킷이면 `None`.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let a: Self = serde_json::from_slice(bytes).ok()?;
        (a.jojal == 1 && a.port != 0 && a.server.len() <= 64).then_some(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_round_trip_and_smaller_than_query() {
        let a = Answer::new(65535, "0123456789abcdef0123456789abcdef");
        let bytes = a.to_bytes();
        assert!(bytes.len() < QUERY.len());
        assert_eq!(Answer::from_bytes(&bytes), Some(a));
        assert_eq!(Answer::from_bytes(b"hello"), None);
        assert_eq!(
            Answer::from_bytes(br#"{"jojal":1,"port":0,"server":"x"}"#),
            None
        );
    }

    #[test]
    fn query_starts_with_its_name_and_is_padded_with_zeros() {
        assert!(QUERY.starts_with(b"jojal-find-v1\0"));
        assert!(QUERY[14..].iter().all(|b| *b == 0));
    }

    #[test]
    fn answers_of_other_versions_or_too_long_are_ignored() {
        let ok = Answer::new(1, "s".repeat(64));
        assert_eq!(Answer::from_bytes(&ok.to_bytes()), Some(ok));
        let long = Answer::new(1, "s".repeat(65));
        assert_eq!(Answer::from_bytes(&long.to_bytes()), None);
        let newer = Answer {
            jojal: 2,
            ..Answer::new(1, "s")
        };
        assert_eq!(Answer::from_bytes(&newer.to_bytes()), None);
    }
}
