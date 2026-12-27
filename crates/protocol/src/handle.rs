//! 사람이 주고받는 이름: `닉네임#태그` (예: `동균#7K3M9-QXT4B`).
//!
//! 닉네임은 본인이 정하고, 태그는 **신원 공개키에서 계산**한다. 서버가 나눠 주는 번호가 아니라서
//! - 어느 서버에 붙어도(집 안 앱이 켠 서버든 서버 PC든) 내 태그가 같고,
//! - 서버가 저장할 닉네임 장부가 필요 없고,
//! - 서버가 "그 태그의 키는 이거야"라고 거짓말하면 받는 쪽이 태그를 다시 계산해 바로 알아챈다.
//!
//! 태그는 10자(50비트)이고, 하나를 계산할 때 해시를 [`STRETCH`]번 돌린다. 그래서 같은 태그가 나오는
//! 키를 일부러 찾으려면 해시를 약 2^64번 돌려야 한다. SHA-512를 초당 75억 번 계산하는 그래픽 카드
//! 한 장으로 80년쯤이다. 예전에는 6자(30비트)여서 한 시간이면 됐다 (#115). 그래도 공개키보다는 짧으므로
//! 태그는 **친구를 처음 찾을 때만** 쓴다. 친구가 된 뒤에는 공개키 전체를 저장해 그것만 믿는다.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};

use crate::identity::PublicKey;

/// 닉네임 최대 길이 (문자 수).
pub const MAX_NICKNAME_CHARS: usize = 20;
/// 태그 길이 (문자 수). 화면에는 읽기 쉽게 반으로 나눠 `7K3M9-QXT4B`처럼 보인다.
pub const TAG_CHARS: usize = 10;
/// 예전 태그 길이. 새 태그의 앞부분과 같다.
const OLD_TAG_CHARS: usize = 6;

/// 태그를 계산할 때 해시를 되풀이하는 횟수 (릴리스 빌드에서 수 ms).
const STRETCH: u32 = 1 << 14;
const TAG_DOMAIN: &[u8] = b"jojal-tag-v1\0";
/// 헷갈리는 I, L, O, U를 뺀 32자 (Crockford base32).
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// 닉네임이나 태그를 읽지 못한 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HandleError {
    #[error("닉네임은 글자, 숫자, 띄어쓰기, -, _, . 로 1~{MAX_NICKNAME_CHARS}자여야 해요")]
    BadNickname,
    #[error("닉네임#태그 형식이 아니에요 (예: 동균#7K3M9-QXT4B)")]
    BadHandle,
    /// 6자이던 때의 태그
    #[error("예전의 짧은 태그예요. 친구에게 Jojal을 새 판으로 바꾸고 새 닉네임#태그를 보내 달라고 해 주세요")]
    OldTag,
}

/// 공개키에서 계산한 태그.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Tag([u8; TAG_CHARS]);

impl Tag {
    /// 공개키의 태그를 계산한다. 일부러 조금 느리므로 결과를 들고 있다가 다시 쓰는 것이 좋다.
    pub fn of(key: &PublicKey) -> Self {
        let mut hash = Sha512::new()
            .chain_update(TAG_DOMAIN)
            .chain_update(key.as_bytes())
            .finalize();
        for _ in 0..STRETCH {
            hash = Sha512::new()
                .chain_update(hash)
                .chain_update(key.as_bytes())
                .finalize();
        }
        // 앞에서부터 5비트씩 한 글자. 8바이트면 12자까지 쓸 수 있다.
        let mut bits = u64::from_be_bytes(hash[..8].try_into().expect("해시는 64바이트"));
        let mut out = [0u8; TAG_CHARS];
        for c in &mut out {
            *c = ALPHABET[(bits >> 59) as usize];
            bits <<= 5;
        }
        Self(out)
    }

    /// 가운데 줄 없는 문자열 (메시지와 파일에 적는 모양).
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("태그는 항상 ASCII")
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (a, b) = self.as_str().split_at(TAG_CHARS / 2);
        write!(f, "{a}-{b}")
    }
}

impl fmt::Debug for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Tag({})", self.as_str())
    }
}

impl FromStr for Tag {
    type Err = HandleError;

    /// 소문자와 헷갈리는 글자(O→0, I·L→1)는 고쳐서 읽고, 가운데 줄과 띄어쓰기는 건너뛴다.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut out = [0u8; TAG_CHARS];
        let mut n = 0;
        for c in s.chars().filter(|c| *c != '-' && !c.is_whitespace()) {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            let c = u8::try_from(c).map_err(|_| HandleError::BadHandle)?;
            if n == TAG_CHARS || !ALPHABET.contains(&c) {
                return Err(HandleError::BadHandle);
            }
            out[n] = c;
            n += 1;
        }
        match n {
            TAG_CHARS => Ok(Self(out)),
            OLD_TAG_CHARS => Err(HandleError::OldTag),
            _ => Err(HandleError::BadHandle),
        }
    }
}

impl Serialize for Tag {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Tag {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// 닉네임을 다듬는다: 앞뒤 공백을 떼고 이어진 공백을 하나로 줄인다.
///
/// 글자(한글 포함), 숫자, 띄어쓰기, `-`, `_`, `.`만 받는다. 줄바꿈이나 보이지 않는 문자,
/// 글 방향을 바꾸는 문자로 다른 사람 이름처럼 보이게 하는 장난을 막는다.
pub fn clean_nickname(s: &str) -> Result<String, HandleError> {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let ok = (1..=MAX_NICKNAME_CHARS).contains(&s.chars().count())
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'));
    if ok {
        Ok(s)
    } else {
        Err(HandleError::BadNickname)
    }
}

/// 두 닉네임이 같은지 (대소문자는 가리지 않음).
pub fn same_nickname(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `닉네임#태그`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handle {
    pub nickname: String,
    pub tag: Tag,
}

impl Handle {
    /// 공개키와 닉네임으로 만든다. 닉네임은 [`clean_nickname`]을 거친다.
    pub fn of(key: &PublicKey, nickname: &str) -> Result<Self, HandleError> {
        Ok(Self {
            nickname: clean_nickname(nickname)?,
            tag: Tag::of(key),
        })
    }
}

impl fmt::Display for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.nickname, self.tag)
    }
}

impl FromStr for Handle {
    type Err = HandleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (nickname, tag) = s.trim().rsplit_once('#').ok_or(HandleError::BadHandle)?;
        Ok(Self {
            nickname: clean_nickname(nickname)?,
            tag: tag.parse()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;

    #[test]
    fn tag_is_stable_and_differs_by_key() {
        // 태그 계산이 바뀌면 모두의 닉네임#태그가 바뀌므로 값을 고정해 둔다.
        let id =
            Identity::from_secret_string("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap();
        assert_eq!(Tag::of(&id.public_key()).as_str(), "R8R57M6WZJ");
        let other = Identity::generate().unwrap().public_key();
        assert_ne!(Tag::of(&id.public_key()), Tag::of(&other));
    }

    #[test]
    fn handle_round_trip_and_forgiving_input() {
        let key = Identity::generate().unwrap().public_key();
        let h = Handle::of(&key, "  동균   맥 ").unwrap();
        assert_eq!(h.nickname, "동균 맥");
        assert_eq!(h.to_string().parse::<Handle>().unwrap(), h);

        let typed: Handle = " 동균#o1lk3mqxt4 ".parse().unwrap();
        assert_eq!(typed.to_string(), "동균#011K3-MQXT4");
        for bad in [
            "동균",
            "동균#",
            "#7K3M9QXT4B",
            "동균#7K3M9QXT4",
            "동균#7K3M9QXT4BB",
            "동균#7K3M9QXT4U",
            "동균#7K3M9",
            "동균#-",
        ] {
            assert!(bad.parse::<Handle>().is_err(), "{bad}");
        }
    }

    #[test]
    fn finding_a_key_with_the_same_tag_takes_over_a_million_times_more_work() {
        // 예전 태그는 30비트였다. 되풀이 횟수가 줄면 그만큼 쉬워지므로 함께 본다.
        let bits = TAG_CHARS as u32 * 5 + STRETCH.ilog2();
        assert!(bits >= 30 + 14 + 20, "{bits}비트");
    }

    #[test]
    fn a_longer_tag_starts_with_the_old_one() {
        let id =
            Identity::from_secret_string("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap();
        assert!(Tag::of(&id.public_key()).as_str().starts_with("R8R57M"));
    }

    #[test]
    fn a_tag_is_shown_in_two_halves_and_read_either_way() {
        let tag: Tag = "7K3M9QXT4B".parse().unwrap();
        assert_eq!(tag.to_string(), "7K3M9-QXT4B");
        for typed in [
            "7K3M9-QXT4B",
            "7k3m9-qxt4b",
            " 7k3m9qxt4b ",
            "7K3M9 - QXT4B",
        ] {
            assert_eq!(typed.parse::<Tag>(), Ok(tag), "{typed:?}");
        }
        // 주고받는 메시지와 파일에는 가운데 줄 없이 적는다.
        assert_eq!(serde_json::to_string(&tag).unwrap(), r#""7K3M9QXT4B""#);
    }

    #[test]
    fn an_old_six_letter_tag_is_explained() {
        assert_eq!("7K3M9Q".parse::<Tag>(), Err(HandleError::OldTag));
        let err = "동균#7k3m9q".parse::<Handle>().unwrap_err();
        assert_eq!(err, HandleError::OldTag);
        assert!(err.to_string().contains("새"), "{err}");
        // 메시지로 와도 옛 태그는 받지 않는다.
        assert!(serde_json::from_str::<Tag>(r#""7K3M9Q""#).is_err());
    }

    #[test]
    fn nicknames() {
        assert_eq!(clean_nickname("a.b-c_d 1").unwrap(), "a.b-c_d 1");
        for bad in ["", "   ", "a#b", "a\u{202e}b", "a\u{200b}b", "a/b"] {
            assert!(clean_nickname(bad).is_err(), "{bad:?}");
        }
        assert!(clean_nickname(&"가".repeat(20)).is_ok());
        assert!(clean_nickname(&"가".repeat(21)).is_err());
        assert!(same_nickname("Mac", "mac"));
        assert!(!same_nickname("Mac", "Mac2"));
    }

    #[test]
    fn tag_is_text_in_json_and_logs() {
        let tag: Tag = "7K3M9QXT4B".parse().unwrap();
        assert_eq!(serde_json::to_string(&tag).unwrap(), "\"7K3M9QXT4B\"");
        assert_eq!(serde_json::from_str::<Tag>("\"7k3m9qxt4b\"").unwrap(), tag);
        assert!(serde_json::from_str::<Tag>("\"7K3M9QXT4\"").is_err());
        assert_eq!(format!("{tag:?}"), "Tag(7K3M9QXT4B)");
    }
}
