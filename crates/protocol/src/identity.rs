//! 기기별 신원 키 (ed25519).
//!
//! 공개키가 곧 그 기기의 신원이다. 친구 추가는 서로의 공개키를 직접 건네받는 것이고,
//! 시그널링 메시지는 모두 이 키로 서명해서 서버가 내용을 바꿔치기하지 못하게 한다.

use std::fmt;
use std::str::FromStr;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

/// 신원 키와 관련된 오류.
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("공개키 형식이 올바르지 않음 (base64url 43자여야 함)")]
    BadPublicKey,
    #[error("비밀키 형식이 올바르지 않음")]
    BadSecretKey,
    #[error("서명 형식이 올바르지 않음")]
    BadSignature,
    #[error("서명이 맞지 않음")]
    InvalidSignature,
    #[error("난수를 만들 수 없음: {0}")]
    Random(String),
}

/// 공개키. 문자열로는 base64url(패딩 없음) 43자로 쓴다.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicKey([u8; 32]);

impl PublicKey {
    /// 32바이트에서 공개키를 만든다. 곡선 위의 점이 아니면 실패한다.
    pub fn from_bytes(bytes: [u8; 32]) -> Result<Self, IdentityError> {
        VerifyingKey::from_bytes(&bytes).map_err(|_| IdentityError::BadPublicKey)?;
        Ok(Self(bytes))
    }

    /// 공개키의 32바이트.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// 사람이 눈으로 대조하기 쉬운 짧은 표시 (앞 8자).
    pub fn short(&self) -> String {
        self.to_string().chars().take(8).collect()
    }

    /// `message`에 대한 서명 `signature`(base64url)가 이 키로 만든 것인지 확인한다.
    pub fn verify(&self, message: &[u8], signature: &str) -> Result<(), IdentityError> {
        let raw = URL_SAFE_NO_PAD
            .decode(signature)
            .map_err(|_| IdentityError::BadSignature)?;
        let raw: [u8; 64] = raw.try_into().map_err(|_| IdentityError::BadSignature)?;
        let sig = Signature::from_bytes(&raw);
        let key = VerifyingKey::from_bytes(&self.0).map_err(|_| IdentityError::BadPublicKey)?;
        key.verify_strict(message, &sig)
            .map_err(|_| IdentityError::InvalidSignature)
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&URL_SAFE_NO_PAD.encode(self.0))
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.short())
    }
}

impl FromStr for PublicKey {
    type Err = IdentityError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let raw = URL_SAFE_NO_PAD
            .decode(s.trim())
            .map_err(|_| IdentityError::BadPublicKey)?;
        let bytes: [u8; 32] = raw.try_into().map_err(|_| IdentityError::BadPublicKey)?;
        Self::from_bytes(bytes)
    }
}

impl Serialize for PublicKey {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PublicKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// 내 신원 (비밀키 포함). 디스크에는 [`Identity::to_secret_string`]으로 저장한다.
pub struct Identity {
    signing: SigningKey,
}

impl Identity {
    /// 운영체제 난수로 새 신원을 만든다.
    pub fn generate() -> Result<Self, IdentityError> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| IdentityError::Random(e.to_string()))?;
        Ok(Self {
            signing: SigningKey::from_bytes(&seed),
        })
    }

    /// 저장해 둔 비밀키 문자열(base64url 32바이트)에서 신원을 읽는다.
    pub fn from_secret_string(s: &str) -> Result<Self, IdentityError> {
        let raw = URL_SAFE_NO_PAD
            .decode(s.trim())
            .map_err(|_| IdentityError::BadSecretKey)?;
        let seed: [u8; 32] = raw.try_into().map_err(|_| IdentityError::BadSecretKey)?;
        Ok(Self {
            signing: SigningKey::from_bytes(&seed),
        })
    }

    /// 디스크에 저장할 비밀키 문자열. 남에게 보여주면 안 된다.
    pub fn to_secret_string(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.signing.to_bytes())
    }

    /// 내 공개키.
    pub fn public_key(&self) -> PublicKey {
        PublicKey(self.signing.verifying_key().to_bytes())
    }

    /// `message`에 서명하고 base64url 문자열로 돌려준다.
    pub fn sign(&self, message: &[u8]) -> String {
        URL_SAFE_NO_PAD.encode(self.signing.sign(message).to_bytes())
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 비밀키는 절대 출력하지 않는다.
        f.debug_struct("Identity")
            .field("public_key", &self.public_key())
            .finish()
    }
}

/// 난수 바이트를 만든다 (서버의 challenge 등).
pub fn random_bytes<const N: usize>() -> Result<[u8; N], IdentityError> {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).map_err(|e| IdentityError::Random(e.to_string()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify() {
        let id = Identity::generate().unwrap();
        let sig = id.sign(b"hello");
        id.public_key().verify(b"hello", &sig).unwrap();
        assert!(id.public_key().verify(b"hellO", &sig).is_err());

        let other = Identity::generate().unwrap();
        assert!(other.public_key().verify(b"hello", &sig).is_err());
    }

    #[test]
    fn public_key_round_trip() {
        let id = Identity::generate().unwrap();
        let text = id.public_key().to_string();
        assert_eq!(text.len(), 43);
        let parsed: PublicKey = text.parse().unwrap();
        assert_eq!(parsed, id.public_key());
        assert!("not-a-key".parse::<PublicKey>().is_err());
    }

    #[test]
    fn secret_round_trip() {
        let id = Identity::generate().unwrap();
        let again = Identity::from_secret_string(&id.to_secret_string()).unwrap();
        assert_eq!(id.public_key(), again.public_key());
    }

    #[test]
    fn debug_hides_secret() {
        let id = Identity::generate().unwrap();
        let dbg = format!("{id:?}");
        assert!(!dbg.contains(&id.to_secret_string()));
    }

    #[test]
    fn malformed_keys_and_signatures_are_told_apart() {
        let id = Identity::generate().unwrap();
        let key = id.public_key();
        // 글자가 base64가 아니거나 길이가 다르면 형식 오류, 형식은 맞는데 틀리면 서명 오류
        for bad in ["", "!!!", "AAAA"] {
            assert!(matches!(
                key.verify(b"m", bad),
                Err(IdentityError::BadSignature)
            ));
            assert!(matches!(
                bad.parse::<PublicKey>(),
                Err(IdentityError::BadPublicKey)
            ));
            assert!(matches!(
                Identity::from_secret_string(bad),
                Err(IdentityError::BadSecretKey)
            ));
        }
        assert!(matches!(
            key.verify(b"m", &id.sign(b"other")),
            Err(IdentityError::InvalidSignature)
        ));
        // 32바이트여도 곡선 위의 점이 아니면 공개키가 아니다
        let mut not_a_point = [0u8; 32];
        not_a_point[0] = 2;
        assert!(PublicKey::from_bytes(not_a_point).is_err());
        assert_eq!(PublicKey::from_bytes(*key.as_bytes()).unwrap(), key);
    }

    #[test]
    fn keys_are_read_with_spaces_around() {
        let id = Identity::generate().unwrap();
        let pasted = format!(" {}\n", id.public_key());
        assert_eq!(pasted.parse::<PublicKey>().unwrap(), id.public_key());
        let saved = format!("{}\n", id.to_secret_string());
        let again = Identity::from_secret_string(&saved).unwrap();
        assert_eq!(again.public_key(), id.public_key());
    }

    #[test]
    fn public_key_is_text_in_json_and_shortened_in_logs() {
        let key = Identity::generate().unwrap().public_key();
        let text = key.to_string();
        assert_eq!(serde_json::to_string(&key).unwrap(), format!("\"{text}\""));
        let back: PublicKey = serde_json::from_str(&format!("\"{text}\"")).unwrap();
        assert_eq!(back, key);
        assert!(serde_json::from_str::<PublicKey>("\"짧음\"").is_err());
        assert_eq!(key.short(), text[..8]);
        assert_eq!(format!("{key:?}"), format!("PublicKey({})", &text[..8]));
    }

    #[test]
    fn debug_still_shows_which_identity() {
        let id = Identity::generate().unwrap();
        assert!(format!("{id:?}").contains(&id.public_key().short()));
    }

    #[test]
    fn random_bytes_are_not_constant() {
        let (a, b) = (random_bytes::<32>().unwrap(), random_bytes::<32>().unwrap());
        assert_ne!(a, b);
        assert_ne!(a, [a[0]; 32]);
    }
}
