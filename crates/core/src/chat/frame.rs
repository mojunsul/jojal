//! 두 앱이 직접 이어진 길로 주고받는 것 (JSON).

use serde::{Deserialize, Serialize};

/// 받는 한 덩이의 최대 크기. 제어 문자만 있는 가장 긴 말도 들어간다.
pub(super) const MAX_FRAME_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub(super) enum Frame {
    /// 말 하나. `stream`과 `seq`는 [`super::store`]의 번호다.
    Say {
        #[serde(rename = "s")]
        stream: String,
        #[serde(rename = "q")]
        seq: u64,
        #[serde(rename = "a")]
        at_ms: u64,
        #[serde(rename = "t")]
        text: String,
    },
    /// 여기까지 받아서 디스크에 남겼다.
    Got {
        #[serde(rename = "s")]
        stream: String,
        #[serde(rename = "q")]
        seq: u64,
    },
    /// 이 판이 모르는, 다음 판이 보낸 것. 무시한다.
    #[serde(other)]
    Unknown,
}

impl Frame {
    pub(super) fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("직렬화는 실패하지 않음")
    }

    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_FRAME_BYTES {
            return None;
        }
        serde_json::from_slice(bytes).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::store::MAX_TEXT_BYTES;

    #[test]
    fn frames_keep_their_shape() {
        let say = Frame::Say {
            stream: "s1".into(),
            seq: 3,
            at_ms: 9,
            text: "안녕".into(),
        };
        let json = r#"{"k":"say","s":"s1","q":3,"a":9,"t":"안녕"}"#;
        assert_eq!(say.encode(), json.as_bytes());
        assert_eq!(Frame::decode(json.as_bytes()), Some(say));
        let got = Frame::Got {
            stream: "s1".into(),
            seq: 3,
        };
        let json = r#"{"k":"got","s":"s1","q":3}"#;
        assert_eq!(got.encode(), json.as_bytes());
        assert_eq!(Frame::decode(json.as_bytes()), Some(got));
    }

    #[test]
    fn frames_of_a_later_version_are_ignored_not_errors() {
        let typing = br#"{"k":"typing","on":true}"#;
        assert_eq!(Frame::decode(typing), Some(Frame::Unknown));
        let more = br#"{"k":"got","s":"s1","q":3,"new":1}"#;
        assert!(matches!(Frame::decode(more), Some(Frame::Got { .. })));
        assert_eq!(Frame::decode(b"nonsense"), None);
    }

    #[test]
    fn the_longest_message_fits() {
        let say = |text: String| Frame::Say {
            stream: "s".repeat(64),
            seq: u64::MAX,
            at_ms: u64::MAX,
            text,
        };
        let longest = say("\u{1}".repeat(MAX_TEXT_BYTES));
        assert_eq!(Frame::decode(&longest.encode()), Some(longest));
        assert_eq!(
            Frame::decode(&say("a".repeat(MAX_FRAME_BYTES)).encode()),
            None
        );
        let room = MAX_FRAME_BYTES - say(String::new()).encode().len();
        assert!(Frame::decode(&say("a".repeat(room)).encode()).is_some());
        assert!(Frame::decode(&say("a".repeat(room + 1)).encode()).is_none());
    }
}
